//! Witness normalization for the credential suite's bounded entry points.
//! Term construction, key checking, byte packing and authentication belong to the suite.
use crate::suite_entry::{BoundedTermOpening, DigestQuadOpening, ObjectDigest, ResourceDigest};

pub struct ResourceOpening<let R:u32> {
    pub kind:u8,
    pub lexical:[u8;R],
    pub lexical_len:u32,
}
/// A subject or predicate as its framed term digest. The signed root binds the
/// encoding P(kind, framed, 0), so no byte opening is needed.
pub struct ResourceDigestOpening {
    pub kind:u8,
    pub framed:Field,
}
/// An object as its framed term digest and signed key. The other fields of a
/// literal are claims, which each value consumer checks against its bytes.
pub struct ObjectDigestOpening {
    pub kind:u8,
    pub framed:Field,
    pub key:Field,
    pub key_class:u8,
    pub datatype:Field,
    pub language:Field,
}
/// Credential quad witness. No term enters by its bytes: an operator that reads
/// a value opens the row's cell instead.
pub struct QuadOpening {
    pub subject:ResourceDigestOpening,
    pub predicate:ResourceDigestOpening,
    pub object:ObjectDigestOpening,
}
/// The digest of a byte resource opening, for fixtures and harnesses.
pub fn digest<let R:u32>(raw:ResourceOpening<R>) -> ResourceDigestOpening {
    assert(raw.lexical_len <= R,"credential resource lexical capacity");
    let framed=if raw.kind==0 {0} else {
        crate::term_bytes::nonliteral_hash(raw.kind,std::collections::bounded_vec::BoundedVec::from_parts_unchecked(raw.lexical,raw.lexical_len))
    };
    ResourceDigestOpening {kind:raw.kind,framed}
}
/// The digest of a byte object opening, for fixtures and harnesses.
pub fn object_digest<let L:u32,let D:u32,let G:u32>(raw:BoundedTermOpening<L,D,G>) -> ObjectDigestOpening {
    if raw.bound {
        let (cell,framed)=crate::term::open_framed_term(raw.kind,
            std::collections::bounded_vec::BoundedVec::from_parts_unchecked(raw.lexical,raw.lexical_len),
            std::collections::bounded_vec::BoundedVec::from_parts_unchecked(raw.datatype,raw.datatype_len),
            std::collections::bounded_vec::BoundedVec::from_parts_unchecked(raw.language,raw.language_len),raw.key,0);
        ObjectDigestOpening {kind:raw.kind,framed,key:cell.key(),key_class:cell.key_class(),
            datatype:cell.datatype(),language:cell.language()}
    } else {
        ObjectDigestOpening {kind:0,framed:0,key:0,key_class:0,datatype:0,language:0}
    }
}
fn resource_digest(raw:ResourceDigestOpening,bound:bool) -> ResourceDigest {
    ResourceDigest {bound,kind:raw.kind,framed:raw.framed}
}

pub fn resource<let R:u32,let L:u32>(raw:ResourceOpening<R>,bound:bool) -> BoundedTermOpening<L,41,1> {
    std::static_assert(R <= L,"resource backing capacity");
    assert(raw.lexical_len <= R,"credential resource lexical capacity");
    let mut lexical=[0;L];
    for i in 0..R {lexical[i]=raw.lexical[i];}
    BoundedTermOpening {bound,kind:raw.kind,lexical,lexical_len:raw.lexical_len,
        datatype:[0;41],datatype_len:0,language:[0;1],language_len:0,key:[0;31]}
}
pub fn optional_resource<let R:u32>(raw:ResourceOpening<R>) -> BoundedTermOpening<R,41,1> {
    resource(raw,raw.kind != 0)
}
/// Retain the proof field's backing while enforcing the selected method bound.
pub fn method<let M:u32>(raw:ResourceOpening<128>) -> BoundedTermOpening<M,41,1> {
    std::static_assert((M > 0) & (M <= 128),"method profile backing");
    assert(raw.lexical_len <= M,"credential method lexical capacity");
    let mut lexical=[0;M];let mut tail:Field=0;
    for i in 0..128 {
        if i < M {lexical[i]=raw.lexical[i];} else {tail=tail+raw.lexical[i] as Field;}
    }
    assert(tail==0,"credential method backing padding");
    BoundedTermOpening {bound:raw.kind != 0,kind:raw.kind,lexical,lexical_len:raw.lexical_len,
        datatype:[0;41],datatype_len:0,language:[0;1],language_len:0,key:[0;31]}
}
pub fn empty<let L:u32>() -> BoundedTermOpening<L,41,1> {
    BoundedTermOpening {bound:false,kind:0,lexical:[0;L],lexical_len:0,
        datatype:[0;41],datatype_len:0,language:[0;1],language_len:0,key:[0;31]}
}
/// Position-derived bounds over the digest witness; every quad is in the default graph.
pub fn normalize<let N:u32>(raw:[QuadOpening;N],count:u32) -> [DigestQuadOpening;N] {
    assert(count <= N,"credential normalization count");
    let mut quads:[DigestQuadOpening;N]=std::mem::zeroed();
    for i in 0..N {
        let bound=i < count;
        let object=raw[i].object;
        quads[i]=DigestQuadOpening {subject:resource_digest(raw[i].subject,bound),
            predicate:resource_digest(raw[i].predicate,bound),
            object:ObjectDigest {bound,kind:object.kind,framed:object.framed,key:object.key,
                key_class:object.key_class,dt:object.datatype,lang:object.language},
            graph:ResourceDigest {bound,kind:0,framed:0}};
    }
    quads
}
fn fixture() -> QuadOpening {
    let term=digest(ResourceOpening{kind:1,lexical:[117,114,110,58],lexical_len:4});
    QuadOpening {subject:term,predicate:term,
        object:ObjectDigestOpening{kind:1,framed:term.framed,key:0,key_class:0,datatype:0,language:0}}
}
#[test]
fn normalized_roles_have_derived_bounds_and_zero_resource_metadata() {
    let raw=normalize([fixture()],1);
    assert(raw[0].subject.bound & raw[0].predicate.bound & raw[0].object.bound & raw[0].graph.bound);
    assert(raw[0].subject.framed==fixture().subject.framed);assert(raw[0].subject.framed!=0);
    assert((raw[0].graph.kind==0) & (raw[0].graph.framed==0));
    let inactive=normalize([fixture()],0);
    assert(!inactive[0].subject.bound & !inactive[0].predicate.bound & !inactive[0].object.bound & !inactive[0].graph.bound);
}
#[test]
fn object_digests_give_the_cell_of_the_bytes() {
    let raw=crate::ops_core_reads::integer(7);
    let mut quad=fixture();quad.object=object_digest(raw);
    let cell=crate::suite_entry::open_credential_digest_quads(normalize([quad],1),1)[0][2];
    let opened=crate::suite_entry::open_bounded_cell(raw,0);
    assert(cell.enc()==opened.enc());
    assert(crate::table::equal_cell(crate::ops_core_suite::table_cell(cell),crate::ops_core_suite::table_cell(opened)));
}
fn altered(change:fn(&mut ObjectDigestOpening)) {
    let mut quad=fixture();let mut object=quad.object;change(&mut object);quad.object=object;
    let _cells=crate::suite_entry::open_credential_digest_quads(normalize([quad],1),1);
}
#[test(should_fail_with="non-literal metadata")]
fn an_iri_object_has_no_key() {altered(|o| {o.key=1;});}
#[test(should_fail_with="non-literal metadata")]
fn an_iri_object_has_no_key_class() {altered(|o| {o.key_class=1;});}
#[test(should_fail_with="non-literal metadata")]
fn an_iri_object_has_no_datatype() {altered(|o| {o.datatype=1;});}
#[test(should_fail_with="non-literal metadata")]
fn a_blank_object_has_no_language() {altered(|o| {o.kind=2;o.language=1;});}
#[test(should_fail_with="object kind")]
fn an_object_is_not_the_default_graph() {altered(|o| {o.kind=0;});}
#[test(should_fail_with="object kind")]
fn an_object_has_a_known_kind() {altered(|o| {o.kind=4;});}
#[test(should_fail_with="non-zero padding")]
fn an_object_after_the_count_is_zero() {
    let mut quad:QuadOpening=std::mem::zeroed();quad.object.datatype=1;
    let _cells=crate::suite_entry::open_credential_digest_quads(normalize([quad],0),1);
}
#[test(should_fail_with="credential resource lexical capacity")]
fn resource_digest_length_matches_its_backing_array() {
    let _digest=digest(ResourceOpening{kind:1,lexical:[117,114,110,58],lexical_len:5});
}
#[test(should_fail_with="credential normalization count")]
fn normalized_count_cannot_exceed_its_shape() {let _quads=normalize([fixture()],2);}
#[test]
fn selected_method_profile_keeps_all_admitted_bytes() {
    let mut raw=ResourceOpening {kind:1,lexical:[0;128],lexical_len:32};
    raw.lexical[31]=97;
    let opened=method::<32>(raw);assert(opened.lexical[31]==97);assert(opened.lexical_len==32);
    raw.lexical[100]=98;raw.lexical_len=101;
    let wide=method::<128>(raw);assert(wide.lexical[100]==98);assert(wide.lexical_len==101);
}
#[test(should_fail_with="credential method lexical capacity")]
fn selected_method_profile_refuses_longer_lexical_forms() {
    let raw=ResourceOpening {kind:1,lexical:[0;128],lexical_len:33};let _opened=method::<32>(raw);
}
#[test(should_fail_with="credential method backing padding")]
fn selected_method_profile_refuses_hidden_backing_bytes() {
    let mut raw=ResourceOpening {kind:1,lexical:[0;128],lexical_len:1};raw.lexical[90]=1;
    let _opened=method::<32>(raw);
}
