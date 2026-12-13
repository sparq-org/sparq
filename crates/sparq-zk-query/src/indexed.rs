//! One verifier-selected access plan shared by lowering, trace evaluation,
//! witness rendering and code generation. The holder never selects the mode.
use crate::{capacity::OpeningProfile, interp::Cell, plan::*, Error};
use std::cmp::Ordering;

#[derive(Clone,Copy,Default)]
pub(crate) struct Interval {
    pub lower: Option<(ParameterId,bool)>,
    pub upper: Option<(ParameterId,bool)>,
}

#[derive(Clone)]
pub(crate) struct Scan {
    pub node:usize,
    pub pattern:[Slot;3],
    pub interval:Interval,
}

#[derive(Default)]
pub(crate) struct Access {
    pub run:Option<u32>,
    pub presence:bool,
    pub scans:Vec<Scan>,
}

impl Access {
    pub fn validate(&self) -> Result<(),Error> {
        if self.run.is_some_and(|n| !(1..=64).contains(&n)) {
            return Err(Error::Capacity("opened run".into()));
        }
        if self.presence && self.scans.is_empty() {
            return Err(Error::Unsupported("presence requires positive ASK".into()));
        }
        Ok(())
    }
    pub fn encode(&self, bytes:&mut Vec<u8>) {
        let Some(run)=self.run else {return};
        bytes.extend(b"POS1");
        bytes.extend(run.to_le_bytes());
        bytes.push(self.presence.into());
        bytes.extend((self.scans.len() as u32).to_le_bytes());
        for scan in &self.scans {
            bytes.extend((scan.node as u32).to_le_bytes());
            for bound in [scan.interval.lower,scan.interval.upper] {
                bytes.push(bound.is_some().into());
                if let Some((p,inclusive))=bound {
                    bytes.extend(p.to_le_bytes());
                    bytes.push(inclusive.into());
                }
            }
        }
    }
}

impl Plan {
    pub(crate) fn indexed(&self)->Access {
        let OpeningProfile::Indexed{run,presence}=self.opening_profile else {return Access::default()};
        let full=Access{run:Some(run),presence,scans:vec![]};
        // A full opening needed anywhere already covers every scan in this slot.
        if self.envelope_features.mask()!=0 || (presence && self.form!=ResultForm::Ask) {return full;}
        let mut scans=vec![];
        for (node,n) in self.nodes.iter().enumerate() {
            let pattern=match &n.operator {
                Operator::Closed(_) => return full,
                Operator::Slice{..} if presence => return full,
                Operator::Scan(pattern) => pattern,
                _=>continue,
            };
            if !presence && !matches!(pattern,
                [Slot::Variable(_),Slot::Parameter(_),_] |
                [Slot::Parameter(_),Slot::Parameter(_),Slot::Parameter(_)]) {
                return full;
            }
            let mut interval=Interval::default();
            if let Slot::Variable(object)=pattern[2] {
                let mut uses=self.nodes.iter().filter(|n|n.operator.inputs().contains(&(node as u32)));
                if let (Some(Node{operator:Operator::Filter(_,expr),..}),None)=(uses.next(),uses.next()) {
                    interval=filter_interval(expr,object,&self.parameters).unwrap_or_default();
                }
            }
            scans.push(Scan{node,pattern:pattern.clone(),interval});
        }
        Access{scans,..full}
    }
}

// Only push a whole direct conjunction with one comparison class. The ordinary
// FILTER still checks the rows. All other expressions keep the complete prefix.
fn filter_interval(expr:&Expr, object:Var, parameters:&[Parameter])->Option<Interval> {
    let mut range=Interval::default();
    let mut class=None;
    let mut stack=vec![expr];
    while let Some(e)=stack.pop() {
        if let Expr::And(a,b)=e {stack.extend([&**a,&**b]);continue}
        let Expr::Compare(op,a,b)=e else {return None};
        let (Expr::Term(Slot::Variable(v)),Expr::Term(Slot::Parameter(p)))=(&**a,&**b) else {return None};
        if *v!=object {return None}
        let Parameter::Term(oxrdf::Term::Literal(l))=&parameters[*p as usize] else {return None};
        let key=sparq_merkle_suite::comparison_key(l);
        use sparq_merkle_suite::key_class::{DECIMAL,DATE};
        if !matches!(key[0], DECIMAL|DATE) || class.replace(key[0]).is_some_and(|k|k!=key[0]) {return None}
        let (bound,inclusive)=match op {
            Compare::Less|Compare::LessOrEqual=>(&mut range.upper,*op==Compare::LessOrEqual),
            Compare::Greater|Compare::GreaterOrEqual=>(&mut range.lower,*op==Compare::GreaterOrEqual),
            Compare::Equal=>return None,
        };
        if bound.replace((*p,inclusive)).is_some(){return None}
    }
    Some(range)
}

impl Scan {
    pub fn compare(&self, row:&[Cell;4], params:&[Option<Cell>])->Ordering {
        let param=|p:u32|params[p as usize].expect("scan constant");
        let cmp=|position:usize| match self.pattern[position] {
            Slot::Parameter(p)=>row[position].enc.cmp(&param(p).enc),
            Slot::Variable(_)=>Ordering::Equal,
        };
        let pred=cmp(1);
        if !pred.is_eq(){return pred}
        let obj=row[2];
        if let Slot::Parameter(p)=self.pattern[2] {
            return obj.key.cmp(&param(p).key).then(cmp(2)).then(cmp(0));
        }
        if let Some((p,_))=self.interval.lower.or(self.interval.upper) {
            let class=obj.key_class.cmp(&param(p).key_class);
            if !class.is_eq(){return class}
            if let Some((lo,inclusive))=self.interval.lower {
                let key=param(lo).key;
                if obj.key<key || (!inclusive && obj.key==key){return Ordering::Less}
            }
            if let Some((hi,inclusive))=self.interval.upper {
                let key=param(hi).key;
                if obj.key>key || (!inclusive && obj.key==key){return Ordering::Greater}
            }
        }
        cmp(0)
    }
}

impl Access {
    // Private positions for one scan and credential. Preserve the original
    // offset so the witness can look up the path without matching by value.
    pub fn select(&self,plan:&Plan,scan:&Scan,rows:&[[Cell;4]],params:&[Option<Cell>])->Result<Vec<usize>,Error> {
        let mut offsets=rows.iter().enumerate().filter(|(_,row)|scan.compare(row,params).is_eq())
            .map(|(i,_)|i).collect::<Vec<_>>();
        if self.presence {
            offsets.retain(|&i| (0..3).all(|p|(0..p).all(|q|scan.pattern[p]!=scan.pattern[q] ||
                rows[i][p].same_term(rows[i][q]))));
            // One existential witness suffices for a single pattern whose
            // only filter (if any) has already been evaluated by the interval.
            let filters=plan.nodes.iter().filter(|n|matches!(n.operator,Operator::Filter(..))).count();
            if self.scans.len()==1 &&
                !plan.nodes.iter().any(|n|matches!(n.operator,Operator::Values(_))) &&
                (filters==0 || (filters==1 && (scan.interval.lower.is_some() || scan.interval.upper.is_some()))) {
                offsets.truncate(1);
            }
        }
        if offsets.len()>self.run.unwrap() as usize {
            return Err(Error::Capacity("opened run".into()));
        }
        Ok(offsets)
    }
}
