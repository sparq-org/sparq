//! Research grade, externally unaudited. The issuer attests that both trees
//! contain the same default-graph VC, sorted as specified, with one issuer.
use poseidon::poseidon2::Poseidon2;
use crate::suite_constants::{MESSAGE_DOMAIN, INDEXED_SUITE_ID, NODE_DOMAIN};
use crate::ops_core_profile::{QuadOpening, normalize, method};
use crate::ops_core_suite::{BoundedCredentialProof, OpenedCredential, verify_mode};
use crate::envelope::{PublicPolicy, HolderEvidence, Membership, from_suite_cell};
use crate::suite_metadata::{metadata_digest, multikey_cell};
use crate::suite_entry::{open_credential_digest_quads, open_bounded_cell};
use crate::term::{open_resource_digest, field_lt};
use crate::table::TermCell;
use crate::ops_core::Dataset;

pub struct Header {
    pub root: Field,
    pub pos: Field,
    pub issuer: Field,
}

fn message<let N:u32>(header: Header, proof: BoundedCredentialProof<N>, count:u32, metadata:Field) -> Field {
    // INDEXED_SUITE_ID is the issuer's length-bound framing of the member name,
    // pinned against the Rust source by crates/sparq-merkle-suite/tests/noir_pin.rs.
    let roots = Poseidon2::hash([header.root, header.pos, header.issuer],3);
    Poseidon2::hash([MESSAGE_DOMAIN,INDEXED_SUITE_ID,proof.salt,count as Field,roots,
        proof.config[0] as Field,proof.config[1] as Field,metadata],8)
}

fn check_count(count:u32, bound:u32, capacity:u32, active:bool) {
    assert((count <= bound) & (bound <= capacity) & ((count > 0) == active), "indexed count");
}

pub fn authenticate<let N:u32,let M:u32>(header:Header,proof:BoundedCredentialProof<N>,
    count:u32,bound:u32,active:bool,mode:u8,revealed:Field,key:Field,policy:PublicPolicy) -> Field {
    check_count(count,bound,N,active);
    let mut signed = 0;
    if active {
        let issuer = open_resource_digest::<1>(1,header.issuer,0);
        let vm = open_bounded_cell(method::<M>(proof.method),0);
        let created = open_bounded_cell(proof.created,0);
        let pk = multikey_cell(proof.pk);
        signed = message(header,proof,count,metadata_digest(created,pk,vm));
        verify_mode(proof,mode,revealed,key,signed,pk.enc());
        crate::envelope::authorize(issuer,vm,pk,policy.issuer_root,policy.issuer_depth,proof.pk,
            Membership {index:proof.issuer_index,siblings:proof.issuer_siblings});
    }
    signed
}

fn check_full(header:Header, root:Field, issuer:Field) {
    assert((root == header.root) & (issuer == open_resource_digest::<1>(1,header.issuer,0).enc()), "indexed full opening");
}

// Full fallback keeps the complete envelope and ordinary hash-order checks.
pub fn full<let N:u32,let R:u32,let L:u32,let M:u32,let C:u32,
    let H:u32,let S:u32,let V:u32,let F:u32>(
    raw:[QuadOpening<R,L>;N],proof:BoundedCredentialProof<N>,
    count:u32,active:bool,bound:u32,index:u32,digest:[u8;32],mode:u8,revealed:Field,key:Field,
    policy:PublicPolicy,evidence:crate::ops_core_envelope::CredentialEvidence<N>,holders:[HolderEvidence;C],
    header:Header,
) -> (OpenedCredential<N>,crate::term::TermCell,[bool;C],Field) {
    let mut view=crate::ops_core_suite::inactive_bounded(raw,proof,count,bound,index,active,revealed,key);
    let mut issuer=crate::term::padding();
    let mut used=[false;C];
    let mut signed=0;
    if active {
        let c=crate::suite::open_digest_credential_revealed(normalize(raw,count),proof.salts,proof.salt,count,
            proof.config,proof.created,method::<M>(proof.method),proof.pk,index);
        let (checked,coverage)=crate::ops_core_envelope::consume::<N,C,H,S,V,F>(c,proof,policy,evidence,holders);
        issuer=checked;used=coverage;
        check_full(header,c.root(),issuer.enc());
        signed=message(header,proof,count,metadata_digest(c.created_at(),c.verification_key(),c.verification_method()));
        verify_mode(proof,mode,revealed,key,signed,c.verification_key().enc());
        view=crate::ops_core_suite::from_authenticated_bounded::<N,R,L,0>(c,raw,index,digest);
    }
    (view,issuer,used,signed)
}

pub struct Leaf<let R:u32,let L:u32,let D:u32> {
    pub raw: QuadOpening<R,L>,
    pub position: u32,
    pub siblings: [Field;D],
}

fn path<let D:u32>(q:Field, salt:Field, position:u32, siblings:[Field;D], count:u32, root:Field) {
    assert((position < count) & (count <= (1 << D)), "indexed position");
    let mut hash=crate::suite::leaf(q,salt,position);
    for i in 0..D {
        if count > (1 << i) {
            let right=((position >> i) & 1)==1;
            let a=if right {siblings[i]} else {hash};
            let b=if right {hash} else {siblings[i]};
            hash=Poseidon2::hash([NODE_DOMAIN,a,b],3);
        } else {
            assert(siblings[i]==0,"indexed path padding");
        }
    }
    assert(hash==root,"indexed path root");
}

fn open<let R:u32,let L:u32,let D:u32,let KEY:u32>(entry:Leaf<R,L,D>,salt:Field,count:u32,
    root:Field,slot:u32) -> [TermCell;3] {
    let raw=normalize([entry.raw],1);
    let q=open_credential_digest_quads(raw,slot+1)[0];
    let hash=crate::suite::quad_hash([q[0].enc(),q[1].enc(),q[2].enc(),q[3].enc()]);
    path(hash,salt,entry.position,entry.siblings,count,root);
    let mut object=from_suite_cell(q[2]);
    if (KEY==1) & (object.kind==3) {
        object=crate::ops_core_suite::checked_bounded_literal(object,raw[0].object);
    }
    [from_suite_cell(q[0]),from_suite_cell(q[1]),object]
}

pub fn positive(result:bool) {
    assert(result,"presence requires true ASK");
}

fn capacity(len:u32, max:u32, active:bool) {
    assert((len<=max) & (active | (len==0)), "opened run capacity");
}

pub fn presence<let R:u32,let L:u32,let D:u32,let K:u32,let T:u32>(
    mut data:Dataset<T>, entries:[Leaf<R,L,D>;K], len:u32,
    salt:Field,count:u32,root:Field,slot:u32) -> Dataset<T> {
    capacity(len,K,count>0);
    for i in 0..K {
        if i<len {
            data.rows[slot*K+i]=open::<R,L,D,0>(entries[i],salt,count,root,slot);
            data.active[slot*K+i]=true;
        }
    }
    data
}

pub struct Query {
    pub pattern:[TermCell;3],
    pub lo:TermCell,
    pub hi:TermCell,
    pub include_lo:bool,
    pub include_hi:bool,
}

fn order(a:Field,b:Field) -> i8 {
    if a==b {0} else if field_lt(a,b) {-1} else {1}
}

// Compare the prefix first. Intervals use one class and the payload, whereas
// exact object matches break equal-value ties with the RDF identity.
fn compare(row:[TermCell;3],query:Query) -> i8 {
    let p=query.pattern;
    let o=row[2];
    let mut cmp=order(row[1].enc,p[1].enc);
    if cmp==0 {
        if p[2].bound {
            cmp=order(o.key,p[2].key);
            if cmp==0 {cmp=order(o.enc,p[2].enc);}
            if (cmp==0)&p[0].bound {cmp=order(row[0].enc,p[0].enc);}
        } else if query.lo.bound | query.hi.bound {
            let class=if query.lo.bound {query.lo.key_class} else {query.hi.key_class};
            cmp=order(o.key_class as Field,class as Field);
            if cmp==0 {
                if query.lo.bound & (field_lt(o.key,query.lo.key) | (!query.include_lo & (o.key==query.lo.key))) {
                    cmp=-1;
                } else if query.hi.bound & (field_lt(query.hi.key,o.key) | (!query.include_hi & (o.key==query.hi.key))) {
                    cmp=1;
                }
            }
        }
    }
    cmp
}

// The issuer sorts an index tree by this key over the whole signed set, so two
// adjacent opened leaves must rise strictly. Ties are impossible because the key
// determines the quad and a credential is a set. The graph is the default graph
// in every leaf of this member, so it is not part of the key.
fn index_key(row:[TermCell;3]) -> [Field;4] { [row[1].enc,row[2].key,row[2].enc,row[0].enc] }

fn ascending(previous:[TermCell;3],next:[TermCell;3]) {
    let a=index_key(previous);
    let b=index_key(next);
    let mut less=false;
    let mut equal=true;
    for i in 0..4 {
        less=less|(equal&field_lt(a[i],b[i]));
        equal=equal&(a[i]==b[i]);
    }
    assert(less,"indexed leaf order");
}

// The opened run is contiguous only when the pattern constrains a prefix of the
// index order, and an interval is an interval only inside one comparison class.
fn prefix(query:Query) {
    assert(query.pattern[1].bound,"indexed order prefix");
    assert(!(query.lo.bound & query.hi.bound) | (query.lo.key_class==query.hi.key_class),
        "indexed interval class");
}

fn adjacent(actual:u32,expected:u32) {
    assert(actual==expected,"indexed adjacency");
}
fn side(actual:i8,expected:i8) {
    assert(actual==expected,"indexed range side");
}
fn boundary(start:u32,len:u32,count:u32) {
    assert((start as u64 + len as u64) <= count as u64,"indexed boundary");
}

pub fn range<let R:u32,let L:u32,let D:u32,let K:u32,let T:u32,let KEY:u32>(
    mut data:Dataset<T>,entries:[Leaf<R,L,D>;K],len:u32,
    salt:Field,count:u32,root:Field,slot:u32,start:u32,
    before:Leaf<R,L,D>,after:Leaf<R,L,D>,query:Query) -> Dataset<T> {
    prefix(query);
    capacity(len,K,count>0);
    boundary(start,len,count);
    let mut previous=[crate::table::unbound();3];
    let mut opened=false;
    if start>0 {
        adjacent(before.position,start-1);
        let row=open::<R,L,D,KEY>(before,salt,count,root,slot);
        side(compare(row,query),-1);
        previous=row;
        opened=true;
    }
    for i in 0..K {
        if i<len {
            adjacent(entries[i].position,start+i);
            let row=open::<R,L,D,KEY>(entries[i],salt,count,root,slot);
            side(compare(row,query),0);
            if opened { ascending(previous,row); }
            previous=row;
            opened=true;
            data.rows[slot*K+i]=row;
            data.active[slot*K+i]=true;
        }
    }
    if start+len<count {
        adjacent(after.position,start+len);
        let row=open::<R,L,D,KEY>(after,salt,count,root,slot);
        side(compare(row,query),1);
        if opened { ascending(previous,row); }
    }
    data
}

#[test(should_fail_with="indexed count")]
fn count_above_public_bound() { check_count(4,3,4,true); }
#[test(should_fail_with="indexed count")]
fn hidden_slot_has_no_leaves() { check_count(1,4,4,false); }
#[test(should_fail_with="indexed full opening")]
fn wrong_full_root() {
    check_full(Header{root:7,pos:8,issuer:9},6,open_resource_digest::<1>(1,9,0).enc());
}
#[test(should_fail_with="indexed full opening")]
fn wrong_issuer() {
    check_full(Header{root:7,pos:8,issuer:9},7,open_resource_digest::<1>(1,10,0).enc());
}
#[test(should_fail_with="indexed position")]
fn position_at_count() { path(3,4,1,[0],1,crate::suite::leaf(3,4,1)); }
#[test(should_fail_with="indexed path padding")]
fn nonzero_unused_sibling() { path(3,4,0,[1],1,crate::suite::leaf(3,4,0)); }
fn two_leaves() -> Field {
    Poseidon2::hash([NODE_DOMAIN,crate::suite::leaf(3,4,0),crate::suite::leaf(5,4,1)],3)
}
#[test]
fn both_directions_and_minimal_depth() {
    path(3,4,0,[crate::suite::leaf(5,4,1),0],2,two_leaves());
    path(5,4,1,[crate::suite::leaf(3,4,0),0],2,two_leaves());
}
#[test(should_fail_with="indexed path root")]
fn wrong_sibling() { path(3,4,0,[7],2,two_leaves()); }
#[test(should_fail_with="indexed path root")]
fn wrong_position() { path(3,4,1,[crate::suite::leaf(5,4,1)],2,two_leaves()); }
#[test(should_fail_with="indexed path root")]
fn wrong_root() { path(3,4,0,[crate::suite::leaf(5,4,1)],2,two_leaves()+1); }
#[test(should_fail_with="presence requires true ASK")]
fn false_presence() { positive(false); }
#[test(should_fail_with="opened run capacity")]
fn over_capacity() { capacity(2,1,true); }
#[test(should_fail_with="opened run capacity")]
fn inactive_slot() { capacity(1,1,false); }
#[test(should_fail_with="indexed adjacency")]
fn non_adjacent_neighbour() { adjacent(3,2); }
#[test(should_fail_with="indexed boundary")]
fn past_signed_end() { boundary(2,1,2); }
fn predicate_order(value:Field) -> i8 {
    let mut p=crate::table::unbound();
    p.bound=true;
    p.enc=10;
    let empty=crate::table::unbound();
    let query=Query{pattern:[empty,p,empty],lo:empty,hi:empty,include_lo:false,include_hi:false};
    p.enc=value;
    compare([empty,p,empty],query)
}
fn leaf_row(predicate:Field,key:Field,identity:Field,subject:Field) -> [TermCell;3] {
    let mut s=crate::table::unbound();s.bound=true;s.kind=1;s.enc=subject;
    let mut p=crate::table::unbound();p.bound=true;p.kind=1;p.enc=predicate;
    let mut o=crate::table::unbound();o.bound=true;o.kind=3;o.key=key;o.enc=identity;
    [s,p,o]
}
#[test]
fn adjacent_leaves_rise_on_each_key_component() {
    ascending(leaf_row(1,9,9,9),leaf_row(2,0,0,0));
    ascending(leaf_row(1,1,9,9),leaf_row(1,2,0,0));
    ascending(leaf_row(1,1,1,9),leaf_row(1,1,2,0));
    ascending(leaf_row(1,1,1,1),leaf_row(1,1,1,2));
}
#[test(should_fail_with="indexed leaf order")]
fn repeated_opened_leaf() { ascending(leaf_row(1,1,1,1),leaf_row(1,1,1,1)); }
#[test(should_fail_with="indexed leaf order")]
fn descending_opened_leaves() { ascending(leaf_row(1,1,1,2),leaf_row(1,1,1,1)); }
#[test(should_fail_with="indexed leaf order")]
fn descending_payload_under_an_equal_prefix() { ascending(leaf_row(1,2,0,0),leaf_row(1,1,9,9)); }
fn interval_query(lo:TermCell,hi:TermCell) -> Query {
    let mut p=crate::table::unbound();p.bound=true;p.kind=1;p.enc=10;
    Query{pattern:[crate::table::unbound(),p,crate::table::unbound()],lo,hi,include_lo:true,include_hi:true}
}
fn interval_bound(class:u8,key:Field) -> TermCell {
    let mut cell=crate::table::unbound();cell.bound=true;cell.kind=3;cell.key_class=class;cell.key=key;
    cell
}
#[test]
fn one_class_interval_is_admitted() {
    prefix(interval_query(interval_bound(4,1),interval_bound(4,9)));
    prefix(interval_query(interval_bound(4,1),crate::table::unbound()));
}
#[test(should_fail_with="indexed interval class")]
fn mixed_class_interval() {
    prefix(interval_query(interval_bound(4,1),interval_bound(5,9)));
}
#[test(should_fail_with="indexed order prefix")]
fn unbound_order_prefix() {
    let empty=crate::table::unbound();
    prefix(Query{pattern:[empty,empty,empty],lo:empty,hi:empty,include_lo:false,include_hi:false});
}
#[test(should_fail_with="indexed range side")]
fn inside_neighbour() { side(predicate_order(10),1); }
#[test(should_fail_with="indexed range side")]
fn extra_leaf() { side(predicate_order(9),0); }
#[test(should_fail_with="indexed range side")]
fn empty_run_wrong_side() { side(predicate_order(9),1); }
