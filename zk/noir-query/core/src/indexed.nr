//! Research grade, externally unaudited. The issuer attests that both trees
//! contain the same default-graph VC, sorted as specified, with one issuer.
use std::collections::bounded_vec::BoundedVec;
use poseidon::poseidon2::Poseidon2;
use crate::suite_constants::{INDEXED_SUITE_ID, NODE_DOMAIN};
use crate::ops_core_profile::{QuadOpening, normalize, optional_digest, optional_object};
use crate::ops_core_suite::{BoundedCredentialProof, OpenedCredential, RevealedWords, table_cell};
use crate::envelope::{HolderEvidence, Membership, Point, PublicPolicy, trust_leaf};
use crate::suite_metadata::{metadata_digest, multikey_cell, open_time};
use crate::suite_entry::{BoundedTermOpening, open_credential_digest_quads, open_method_cell, open_object_cell};
use crate::term::{bounded_lt, field_lt, open_resource_digest};
use crate::table::{TermCell, equal_cell};
use crate::ops_core::Dataset;

/// The signed roots and issuer digest, and the lexical form of the creation time.
pub struct Header {
    pub root: Field,
    pub pos: Field,
    pub issuer: Field,
    pub created: [u8;32],
    pub created_len: u32,
}

fn message<let N:u32>(header: Header, proof: BoundedCredentialProof<N>, count:u32, metadata:Field) -> Field {
    // INDEXED_SUITE_ID is the issuer's length-bound framing of the member name,
    // pinned against the Rust source by crates/sparq-merkle-suite/tests/noir_pin.rs.
    let roots = Poseidon2::hash([header.root, header.pos, header.issuer],3);
    crate::suite::signed_message_for_suite(INDEXED_SUITE_ID,proof.salt,count,roots,proof.config,metadata)
}

/// The key part of an issuer trust leaf names the indexed member, as the signed
/// message does, so a key authorized for the ordinary member is not authorized here.
fn suite_key(pk:Point) -> Field { Poseidon2::hash([INDEXED_SUITE_ID,pk.x,pk.y],3) }

fn check_count(count:u32, bound:u32, capacity:u32, active:bool) {
    assert((count <= bound) & (bound <= capacity) & ((count > 0) == active), "indexed count");
}

fn check_header_padding(header:Header) {
    assert((header.root==0)&(header.pos==0)&(header.issuer==0)&(header.created_len==0)&(header.created==[0;32]),
        "indexed header padding");
}

fn created_text(header:Header) -> BoundedVec<u8,32> {
    BoundedVec::from_parts_unchecked(header.created,header.created_len)
}

/// Authenticate one slot whose scans open single quads. The caller checks the
/// quads against `header.pos`.
pub fn authenticate<let N:u32>(header:Header,proof:BoundedCredentialProof<N>,
    count:u32,bound:u32,active:bool,mode:u8,revealed:RevealedWords,policy:PublicPolicy) -> (Field,Field) {
    assert(mode<=1,"suite signature mode");
    check_count(count,bound,N,active);
    let mut signed = 0;
    let mut authorized = 0;
    if active {
        let issuer = open_resource_digest::<1>(1,header.issuer,0);
        let method = open_method_cell(optional_digest(proof.method));
        let created = open_object_cell(optional_object(proof.created),0);
        assert(open_time(created,created_text(header)).known() | !created.bound(),"indexed creation time");
        let key = multikey_cell(proof.pk);
        signed = message(header,proof,count,metadata_digest(created,key,method));
        crate::ops_core_suite::check_indexed_words(proof,mode,revealed,signed,key.enc(),method.enc());
        // The signed key cell above is constructed directly from the trust leaf's key.
        assert(method.bound(),"issuer identity kind");
        let member = Membership {index:proof.issuer_index,siblings:proof.issuer_siblings};
        assert(crate::envelope::set_merkle_root(trust_leaf(issuer,method,suite_key(proof.pk)),member,policy.issuer_depth)
            ==policy.issuer_root,"issuer authorization set");
        authorized = issuer.enc();
        crate::ops_core_suite::check_revealed_issuer(mode,active,authorized,revealed[3]);
    } else {
        check_header_padding(header);
        crate::ops_core_suite::assert_unrevealed(revealed);
        crate::ops_core_suite::check_bounded_proof_padding(proof);
    }
    crate::ops_core_suite::check_signature(active,mode,proof,signed);
    (signed,authorized)
}

/// An indexed opening admits one credential per issuer: the occupied slots
/// carry pairwise different signed issuer digests.
pub fn one_credential_per_issuer<let C:u32>(headers:[Header;C],active:[bool;C]) {
    for i in 0..C {
        for j in 0..C {
            if i<j {
                assert(!(active[i] & active[j]) | (headers[i].issuer != headers[j].issuer),
                    "indexed issuer repeated");
            }
        }
    }
}

fn check_full(header:Header, root:Field, issuer:Field) {
    assert((root == header.root) & (issuer == open_resource_digest::<1>(1,header.issuer,0).enc()), "indexed full opening");
}

/// The complete opening under the indexed member's message and trust leaf, for a
/// plan that no path or range serves. It keeps the complete envelope and the
/// ordinary hash-order checks.
pub fn full<let N:u32,let C:u32,let H:u32,let S:u32,let V:u32,let F:u32>(
    raw:[QuadOpening;N],proof:BoundedCredentialProof<N>,
    count:u32,active:bool,bound:u32,index:u32,digest:[u8;32],mode:u8,revealed:RevealedWords,
    policy:PublicPolicy,evidence:crate::ops_core_envelope::CredentialEvidence<N>,holders:[HolderEvidence;C],
    header:Header,
) -> (OpenedCredential<N>,crate::term::TermCell,[bool;C]) {
    let mut view=crate::ops_core_suite::inactive_bounded(raw,proof,count,bound,index,active,revealed);
    let mut issuer=crate::term::padding();
    let mut used=[false;C];
    let mut signed=0;
    assert(mode<=1,"suite signature mode");
    if active {
        let c=crate::suite::open_digest_credential_revealed(normalize(raw,count),proof.salts,proof.salt,count,
            proof.config,optional_object(proof.created),optional_digest(proof.method),Option::some(created_text(header)),
            proof.pk,index);
        assert(!c.created_at().bound() | c.created().known(),"indexed creation time");
        signed=message(header,proof,count,metadata_digest(c.created_at(),c.verification_key(),c.verification_method()));
        crate::ops_core_suite::check_indexed_words(proof,mode,revealed,signed,c.verification_key().enc(),c.verification_method().enc());
        issuer=crate::envelope::authorize_issuer(c,policy.issuer_root,policy.issuer_depth,suite_key(proof.pk),
            Membership{index:proof.issuer_index,siblings:proof.issuer_siblings});
        crate::ops_core_suite::check_revealed_issuer(mode,active,issuer.enc(),revealed[3]);
        used=crate::ops_core_envelope::check_selected_policy::<N,C,H,S,V,F>(c,issuer,policy,evidence,holders);
        check_full(header,c.root(),issuer.enc());
        view=crate::ops_core_suite::from_quads(c.quads(),c.count(),signed,[c.content(),0],index,digest);
    } else {
        check_header_padding(header);
    }
    crate::ops_core_suite::check_signature(active,mode,proof,signed);
    (view,issuer,used)
}

/// One quad and its path in the tree of the index order.
pub struct Leaf<let D:u32> {
    pub raw: QuadOpening,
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

fn open<let D:u32>(entry:Leaf<D>,salt:Field,count:u32,root:Field,slot:u32) -> [TermCell;3] {
    let q=open_credential_digest_quads(normalize([entry.raw],1),slot+1)[0];
    crate::ops_core_suite::check_input_predicate(q[1].identity());
    let hash=crate::suite::quad_hash([q[0].enc(),q[1].enc(),q[2].enc(),q[3].enc()]);
    path(hash,salt,entry.position,entry.siblings,count,root);
    [table_cell(q[0]),table_cell(q[1]),table_cell(q[2])]
}

/// Check the key and the metadata of a row's object against its bytes. The
/// datatype is the opened one, so the admitted domain is the suite's whole key
/// relation.
fn check_key<let L:u32,let DT:u32,let LG:u32>(object:TermCell,raw:BoundedTermOpening<L,DT,LG>) {
    if object.kind==3 {
        let opened=crate::term::open_literal_for_key_check(raw,0);
        let checked=crate::term::check_literal_key_for(opened,opened.cell().datatype()).cell();
        assert(equal_cell(table_cell(checked),object),"read opening differs from input cell");
    } else {
        assert(crate::suite_entry::is_absent(raw),"unused read opening padding");
    }
}

pub fn positive(result:bool) {
    assert(result,"presence requires true ASK");
}

fn capacity(len:u32, max:u32, active:bool) {
    assert((len<=max) & (active | (len==0)), "opened run capacity");
}

pub fn presence<let D:u32,let K:u32,let T:u32>(
    mut data:Dataset<T>, entries:[Leaf<D>;K], len:u32,
    salt:Field,count:u32,root:Field,slot:u32) -> Dataset<T> {
    capacity(len,K,count>0);
    for i in 0..K {
        if i<len {
            data.rows[slot*K+i]=open(entries[i],salt,count,root,slot);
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

/// The least and the greatest value of a comparison class in the 31 key bytes.
global CLASS_UNIT:Field=0x1000000000000000000000000000000000000000000000000000000000000;

impl Query {
    fn interval(self) -> bool { self.lo.bound | self.hi.bound }
    /// The least and the greatest index key of the run. A component that the
    /// pattern leaves open is zero here and in `project`. An interval is an
    /// inclusive range of keys inside one class.
    fn bounds(self) -> ([Field;4],[Field;4]) {
        let p=self.pattern;
        if p[2].bound {
            let key=[p[1].enc,p[2].key,p[2].enc,if p[0].bound {p[0].enc} else {0}];
            (key,key)
        } else {
            let class=if self.lo.bound {self.lo.key_class} else {self.hi.key_class} as Field;
            let lo=if self.lo.bound {self.lo.key+(!self.include_lo) as Field} else {class*CLASS_UNIT};
            let hi=if self.hi.bound {self.hi.key-(!self.include_hi) as Field} else {(class+1)*CLASS_UNIT-1};
            if self.interval() {([p[1].enc,lo,0,0],[p[1].enc,hi,0,0])} else {([p[1].enc,0,0,0],[p[1].enc,0,0,0])}
        }
    }
    fn project(self,row:[TermCell;3]) -> [Field;4] {
        let p=self.pattern;
        [row[1].enc,
            if p[2].bound | self.interval() {row[2].key} else {0},
            if p[2].bound {row[2].enc} else {0},
            if p[2].bound & p[0].bound {row[0].enc} else {0}]
    }
    fn before(self,row:[TermCell;3]) { side(less(self.project(row),self.bounds().0)); }
    fn after(self,row:[TermCell;3]) { side(less(self.bounds().1,self.project(row))); }
    /// Only an interval orders a row of the run. Every other pattern fixes it.
    fn inside(self,row:[TermCell;3]) {
        let (lo,hi)=self.bounds();
        let key=self.project(row);
        if self.interval() & !self.pattern[2].bound {
            side(key[0]==lo[0]);
            // Keys have 31 bytes, and a bound is at most one outside them.
            side(!bounded_lt::<249>(key[1],lo[1]) & !bounded_lt::<249>(hi[1],key[1]));
        } else {
            side(key==lo);
        }
    }
}

/// The order of two index keys, decided by their first different component.
fn less(a:[Field;4],b:[Field;4]) -> bool {
    let mut pair=(0,0);
    let mut found=false;
    for i in 0..4 {
        let first=!found & (a[i]!=b[i]);
        pair=if first {(a[i],b[i])} else {pair};
        found=found|first;
    }
    field_lt(pair.0,pair.1)
}

// The issuer sorts an index tree by this key over the whole signed set, so two
// adjacent opened leaves must rise strictly. Ties are impossible because the key
// determines the quad and a credential is a set. The graph is the default graph
// in every leaf of this member, so it is not part of the key.
fn index_key(row:[TermCell;3]) -> [Field;4] { [row[1].enc,row[2].key,row[2].enc,row[0].enc] }

fn ascending(previous:[TermCell;3],next:[TermCell;3]) {
    assert(less(index_key(previous),index_key(next)),"indexed leaf order");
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
fn side(holds:bool) {
    assert(holds,"indexed range side");
}
fn boundary(start:u32,len:u32,count:u32) {
    assert((start as u64 + len as u64) <= count as u64,"indexed boundary");
}

/// The rows of one contiguous run and its two neighbours. A selector that reads
/// the object key supplies the K+2 object openings of the entries, the
/// predecessor and the successor. Any other selector supplies none.
pub fn range<let D:u32,let K:u32,let T:u32,let O:u32,let L:u32,let DT:u32,let LG:u32>(
    mut data:Dataset<T>,entries:[Leaf<D>;K],len:u32,
    salt:Field,count:u32,root:Field,slot:u32,start:u32,
    before:Leaf<D>,after:Leaf<D>,objects:[BoundedTermOpening<L,DT,LG>;O],query:Query) -> Dataset<T> {
    std::static_assert((O==0)|(O==K+2),"indexed object openings");
    prefix(query);
    assert((O!=0) | !(query.pattern[2].bound | query.interval()),"indexed object openings");
    capacity(len,K,count>0);
    boundary(start,len,count);
    let mut previous=[crate::table::unbound();3];
    let mut opened=false;
    if start>0 {
        adjacent(before.position,start-1);
        let row=open(before,salt,count,root,slot);
        if O!=0 {check_key(row[2],objects[K]);}
        query.before(row);
        previous=row;
        opened=true;
    }
    for i in 0..K {
        if i<len {
            adjacent(entries[i].position,start+i);
            let row=open(entries[i],salt,count,root,slot);
            if O!=0 {check_key(row[2],objects[i]);}
            query.inside(row);
            if opened { ascending(previous,row); }
            previous=row;
            opened=true;
            data.rows[slot*K+i]=row;
            data.active[slot*K+i]=true;
        }
    }
    if start+len<count {
        adjacent(after.position,start+len);
        let row=open(after,salt,count,root,slot);
        if O!=0 {check_key(row[2],objects[K+1]);}
        query.after(row);
        if opened { ascending(previous,row); }
    }
    data
}

fn signed_header() -> Header { Header{root:7,pos:8,issuer:9,created:[0;32],created_len:0} }
fn slot(issuer:Field) -> Header { Header{root:1,pos:2,issuer,created:[0;32],created_len:0} }
#[test]
fn occupied_slots_carry_one_credential_per_issuer() {
    one_credential_per_issuer([slot(3),slot(4)],[true,true]);
    // An empty slot holds no credential, so its header is not compared.
    one_credential_per_issuer([slot(3),slot(3)],[true,false]);
    one_credential_per_issuer([slot(3),slot(3)],[false,false]);
}
#[test(should_fail_with="indexed issuer repeated")]
fn two_occupied_slots_share_an_issuer() {
    one_credential_per_issuer([slot(3),slot(3)],[true,true]);
}
#[test(should_fail_with="indexed issuer repeated")]
fn a_later_slot_pair_shares_an_issuer() {
    one_credential_per_issuer([slot(3),slot(4),slot(4)],[true,true,true]);
}
fn content_iri<let N:u32>(text:[u8;N]) -> crate::term::TermCell {
    let none=std::collections::bounded_vec::BoundedVec::<u8,1>::new();
    crate::term::open_term(1,std::collections::bounded_vec::BoundedVec::<u8,N>::from_array(text),none,none,[0;31],0)
}
fn content_quad<let N:u32>(object:[u8;N]) -> [crate::term::TermCell;4] {
    let none=std::collections::bounded_vec::BoundedVec::<u8,1>::new();
    [content_iri("urn:s".as_bytes()),content_iri("urn:p".as_bytes()),content_iri(object),
        crate::term::open_term(0,none,none,none,[0;31],0)]
}
fn content_root(quads:[[crate::term::TermCell;4];1],salt:Field) -> Field {
    crate::suite::credential_root(quads,[crate::suite::leaf_salt(salt,0)],salt,1)
}
fn content_of(quads:[[crate::term::TermCell;4];1]) -> Field { crate::credential_content::digest(quads,1) }
#[test]
fn indexed_content_digest_ignores_capacity_and_salt() {
    let quads=[content_quad("urn:o".as_bytes())];
    let padded=[quads[0],content_quad("urn:q".as_bytes())];
    assert(content_of(quads)==crate::credential_content::digest(padded,1));
    assert(content_of(quads)!=crate::credential_content::digest(padded,2));
    assert(content_of(quads)!=content_of([content_quad("urn:q".as_bytes())]));
    // The tree salt changes the root and so the signed message, not the content.
    assert(content_root(quads,7)!=content_root(quads,8));
}
#[test(should_fail_with="duplicate credential content")]
fn indexed_fallback_refuses_equal_content_from_one_issuer() {
    // Two issuances of one document under different tree salts.
    let a=content_of([content_quad("urn:o".as_bytes())]);
    let b=content_of([content_quad("urn:o".as_bytes())]);
    crate::ops_core_statement::check_suite_dataset([9,3,8],[3,4,3],[[a,0],[a,0],[b,0]],3,[0;32],[0;32]);
}
#[test(should_fail_with="indexed count")]
fn count_above_public_bound() { check_count(4,3,4,true); }
#[test(should_fail_with="indexed count")]
fn hidden_slot_has_no_leaves() { check_count(1,4,4,false); }
#[test(should_fail_with="indexed full opening")]
fn wrong_full_root() {
    check_full(signed_header(),6,open_resource_digest::<1>(1,9,0).enc());
}
#[test(should_fail_with="indexed full opening")]
fn wrong_issuer() {
    check_full(signed_header(),7,open_resource_digest::<1>(1,10,0).enc());
}
#[test(should_fail_with="indexed position")]
fn position_at_count() { path(3,4,1,[0],1,crate::suite::leaf(3,4,1)); }
#[test(should_fail_with="indexed header padding")]
fn an_empty_slot_has_no_header() { check_header_padding(signed_header()); }
#[test(should_fail_with="indexed header padding")]
fn an_empty_slot_has_no_creation_time() {
    let mut header=Header{root:0,pos:0,issuer:0,created:[0;32],created_len:0};
    header.created[31]=1;
    check_header_padding(header);
}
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
fn predicate_query() -> Query {
    let mut p=crate::table::unbound();
    p.bound=true;
    p.enc=10;
    let empty=crate::table::unbound();
    Query{pattern:[empty,p,empty],lo:empty,hi:empty,include_lo:false,include_hi:false}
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
fn inside_neighbour() { predicate_query().after(leaf_row(10,0,0,0)); }
#[test(should_fail_with="indexed range side")]
fn extra_leaf() { predicate_query().inside(leaf_row(9,0,0,0)); }
fn key_bound(class:Field,payload:Field) -> Field { class*CLASS_UNIT+payload }
fn between(lo:Field,hi:Field,include:bool) -> Query {
    let mut query=interval_query(interval_bound(4,key_bound(4,lo)),interval_bound(4,key_bound(4,hi)));
    query.include_lo=include;query.include_hi=include;
    query
}
#[test]
fn interval_sides_follow_the_bounds() {
    let row=|key:Field| leaf_row(10,key,5,5);
    let closed=between(3,7,true);
    closed.before(row(key_bound(4,2)));closed.inside(row(key_bound(4,3)));
    closed.inside(row(key_bound(4,7)));closed.after(row(key_bound(4,8)));
    let open=between(3,7,false);
    open.before(row(key_bound(4,3)));open.inside(row(key_bound(4,4)));
    open.inside(row(key_bound(4,6)));open.after(row(key_bound(4,7)));
    // Another predicate or another class is outside for every key.
    closed.before(leaf_row(9,key_bound(4,5),5,5));closed.after(leaf_row(11,key_bound(4,5),5,5));
    closed.before(row(key_bound(3,5)));closed.after(row(key_bound(5,5)));closed.before(row(0));
    // A missing bound ends at the edge of the class.
    let empty=crate::table::unbound();
    let least=interval_query(interval_bound(4,key_bound(4,3)),empty);
    least.inside(row(key_bound(5,0)-1));least.after(row(key_bound(5,0)));
    let greatest=interval_query(empty,interval_bound(4,key_bound(4,7)));
    greatest.inside(row(key_bound(4,0)));greatest.before(row(key_bound(4,0)-1));
}
#[test(should_fail_with="indexed range side")]
fn interval_excludes_a_smaller_key() { between(3,7,true).inside(leaf_row(10,key_bound(4,2),5,5)); }
#[test(should_fail_with="indexed range side")]
fn interval_excludes_a_greater_key() { between(3,7,true).inside(leaf_row(10,key_bound(4,8),5,5)); }
#[test(should_fail_with="indexed range side")]
fn interval_excludes_an_exclusive_bound() { between(3,7,false).inside(leaf_row(10,key_bound(4,7),5,5)); }
#[test(should_fail_with="indexed range side")]
fn interval_excludes_another_predicate() { between(3,7,true).inside(leaf_row(11,key_bound(4,5),5,5)); }
fn above(payload:Field,include:bool) -> Query {
    let mut query=interval_query(interval_bound(4,key_bound(4,payload)),crate::table::unbound());
    query.include_lo=include;
    query
}
#[test(should_fail_with="indexed range side")]
fn a_missing_bound_excludes_the_next_class() { above(3,true).inside(leaf_row(10,key_bound(5,0),5,5)); }
#[test]
fn an_exclusive_last_key_leaves_an_empty_run() {
    let query=above(CLASS_UNIT-1,false);
    query.before(leaf_row(10,key_bound(5,0)-1,9,9));
    query.after(leaf_row(10,key_bound(5,0),0,0));
}
#[test(should_fail_with="indexed range side")]
fn an_exclusive_last_key_is_outside() { above(CLASS_UNIT-1,false).inside(leaf_row(10,key_bound(5,0)-1,9,9)); }
#[test(should_fail_with="indexed range side")]
fn an_exclusive_last_key_does_not_admit_the_next_class() { above(CLASS_UNIT-1,false).inside(leaf_row(10,key_bound(5,0),0,0)); }
#[test(should_fail_with="indexed range side")]
fn interval_neighbour_inside_the_run() { between(3,7,true).before(leaf_row(10,key_bound(4,3),5,5)); }
fn object_query(subject:bool) -> Query {
    let mut query=predicate_query();
    let row=leaf_row(10,4,6,8);
    query.pattern[2]=row[2];
    if subject {query.pattern[0]=row[0];}
    query
}
#[test]
fn object_patterns_break_equal_keys_by_identity() {
    let query=object_query(false);
    query.before(leaf_row(10,4,5,9));query.inside(leaf_row(10,4,6,1));query.after(leaf_row(10,4,7,0));
    query.before(leaf_row(10,3,9,9));query.after(leaf_row(10,5,0,0));
    let whole=object_query(true);
    whole.before(leaf_row(10,4,6,7));whole.inside(leaf_row(10,4,6,8));whole.after(leaf_row(10,4,6,9));
}
#[test(should_fail_with="indexed range side")]
fn equal_key_of_another_object_is_outside() { object_query(false).inside(leaf_row(10,4,7,8)); }
#[test(should_fail_with="indexed range side")]
fn another_subject_is_outside_a_whole_triple() { object_query(true).inside(leaf_row(10,4,6,9)); }
fn no_openings() -> [BoundedTermOpening<1,1,1>;0] { [] }
#[test(should_fail_with="indexed object openings")]
fn an_object_selector_needs_the_openings() {
    let leaf:Leaf<1> = std::mem::zeroed();
    let _data=range(crate::ops_core_suite::empty_dataset::<1>(),[leaf],0,7,2,0,0,0,leaf,leaf,no_openings(),object_query(false));
}
#[test]
fn key_checks_read_the_bytes_of_a_literal() {
    let raw=crate::ops_core_reads::integer(7);
    check_key(table_cell(crate::suite_entry::open_bounded_cell(raw,0)),raw);
    check_key(leaf_row(1,0,0,0)[0],crate::ops_core_profile::empty::<65>());
}
fn forged_key(change:fn(&mut TermCell),raw:BoundedTermOpening<65,41,1>) {
    let mut object=table_cell(crate::suite_entry::open_bounded_cell(crate::ops_core_reads::integer(7),0));
    change(&mut object);
    check_key(object,raw);
}
#[test(should_fail_with="read opening differs from input cell")]
fn key_checks_refuse_another_spelling() { forged_key(|_| {},crate::ops_core_reads::integer(8)); }
#[test(should_fail_with="read opening differs from input cell")]
fn key_checks_refuse_a_claimed_class() { forged_key(|c| {c.key_class=8;},crate::ops_core_reads::integer(7)); }
#[test(should_fail_with="key disagrees with lexical form")]
fn key_checks_recompute_the_key() {
    let mut raw=crate::ops_core_reads::integer(7);raw.key[30]=raw.key[30]+1;
    check_key(table_cell(crate::suite_entry::open_bounded_cell(raw,0)),raw);
}
#[test(should_fail_with="unused read opening padding")]
fn key_checks_refuse_bytes_for_a_resource() { check_key(leaf_row(1,0,0,0)[0],crate::ops_core_reads::integer(7)); }
// A real two-leaf tree with a gap between its predicate identities. Every
// bracket carries its own authentication path, even when the run is empty.
fn bracket_raw(framed:Field) -> QuadOpening {
    let resource=|framed:Field| crate::ops_core_profile::ResourceDigestOpening{kind:1,framed};
    QuadOpening {subject:resource(3),predicate:resource(framed),
        object:crate::ops_core_profile::ObjectDigestOpening{kind:1,framed:5,key:0,key_class:0,datatype:0,language:0}}
}
fn bracket_hash(raw:QuadOpening,position:u32) -> Field {
    let q=open_credential_digest_quads(normalize([raw],1),1)[0];
    crate::suite::leaf(crate::suite::quad_hash([q[0].enc(),q[1].enc(),q[2].enc(),q[3].enc()]),7,position)
}
fn empty_window(start:u32, gap:u32, move_left:bool, move_right:bool) {
    let a=open_resource_digest::<1>(1,1,0).identity();
    let b=open_resource_digest::<1>(1,2,0).identity();
    let ascending_ab=field_lt(a,b);
    let low=if ascending_ab {a} else {b};
    let high=if ascending_ab {b} else {a};
    let first=bracket_raw(if ascending_ab {1} else {2});
    let last=bracket_raw(if ascending_ab {2} else {1});
    let left=bracket_hash(first,0);
    let right=bracket_hash(last,1);
    let root=Poseidon2::hash([NODE_DOMAIN,left,right],3);
    let before=Leaf{raw:first,position:0,siblings:[right]};
    let after=Leaf{raw:last,position:1,siblings:[left]};
    let mut query=interval_query(crate::table::unbound(),crate::table::unbound());
    query.pattern[1].enc=if gap==0 {low-1} else if gap==1 {low+1} else {high+1};
    let data=range(crate::ops_core_suite::empty_dataset::<1>(),[before],0,
        7,2,root,0,start,if (start==2)|move_left {after} else {before},
        if (start==0)|move_right {before} else {after},no_openings(),query);
    assert(!data.active[0]);
}
#[test]
fn empty_runs_at_both_boundaries_and_inside() {
    for i in 0..3 { empty_window(i,i,false,false); }
}
#[test(should_fail_with="indexed range side")]
fn empty_run_wrong_side() { empty_window(1,0,false,false); }
#[test(should_fail_with="indexed range side")]
fn empty_run_wrong_successor() { empty_window(1,2,false,false); }
#[test(should_fail_with="indexed adjacency")]
fn empty_run_moved_predecessor() { empty_window(1,1,true,false); }
#[test(should_fail_with="indexed adjacency")]
fn empty_run_moved_successor() { empty_window(1,1,false,true); }
