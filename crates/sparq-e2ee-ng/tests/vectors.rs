//! **Golden test vectors** (research doc §9 requires test vectors before the
//! suite can be called production-ready). These pin the *exact* deterministic
//! wire bytes of every primitive so the encoding + the concrete v0 crypto
//! composition cannot silently drift. Ed25519 signing, HKDF, and (given a fixed
//! key/nonce) XChaCha20-Poly1305 are all deterministic, so every value below is
//! reproducible. Primitive inputs are in `cargo run --example gen_vectors`;
//! the multi-block object inputs are in `object_vector` below.
//!
//! A change to any of these strings is a **wire-format break** and must be a
//! deliberate, reviewed version bump — never an accident.

use sparq_e2ee_ng::capability::{
    base_grant, unwrap_capability, Authority, BranchReadSecret, Capability, ScopedBranch, Validity,
};
use sparq_e2ee_ng::cbor::Limits;
use sparq_e2ee_ng::envelope::{
    open_block, seal_block, BlockContext, BlockEnvelope, Commit, ObjectKind,
};
use sparq_e2ee_ng::epoch::{EpochTransition, HistoryPolicy};
use sparq_e2ee_ng::ids::{
    AuthorKeyId, BlockId, BranchId, CommitId, Epoch, ObjectId, ObjectRoot, RepoId, Secret32, TopicId,
};
use sparq_e2ee_ng::keyschedule::{block_key, object_key, read_secret_digest};
use sparq_e2ee_ng::object::{seal_object_deterministic, ObjectLayout, ObjectLimits, SealedObject};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::suite::AEAD_NONCE_LEN;
use sparq_e2ee_ng::wrap::{wrap_with, RecipientSecretKey, WrappedSecret};

const OBJECT_KEY: &str = "f047a88d13eceb6c4ae04aab8c60097a9550a1f53a817a711bfd3482c04b2da8";
const BLOCK_KEY: &str = "285777cd44c36e35570b889f786fd170ff8571d0fab1cd2ae7c379c70b422942";
const READ_SECRET_DIGEST: &str = "30fdc36d53bba0d30610e8f4ab4689ab1a5c8c4904194c438264f26f115c2cbc";
const CAP_ID: &str = "0d04eb99a3fd31fb42bd094c2ad010e231e0ab5a07182a01a22c74e3a128fba3";
const EPOCH_TRANSITION: &str = concat!(
    "ab010002582001010101010101010101010101010101010101010101010101010101010101010358",
    "20020202020202020202020202020202020202020202020202020202020202020204070508065820",
    "03030303030303030303030303030303030303030303030303030303030303030758200404040404",
    "040404040404040404040404040404040404040404040404040404088158208139770ea87d175f56",
    "a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394096c666f72776172642d6f6e6c790a5840",
    "d65ba519a51f1067390a46a09ea3b37922c3e904e48240ad371dc29df9a7a3203c39a111b2ad469b",
    "462c7c4a0c2b90254d1013a3b015057a3afdede18aa162070b5820dd0d021bd99224a065e14ff9c0",
    "ec0c456b7c4bab6b3f37026d6d4b1d6d6d39cb",
);
const COMMIT_ID_OF_BLOCK: &str =
    "814a9a0164fe1573dd301684ebd319a980f817681a107463a5f58d6d23b53392";

// Secret-bearing capabilities. The single-branch one has no field 19; the
// two-branch one carries it, and is also pinned recipient-wrapped.
const CAP_SECRET: &str = concat!(
    "af010002582001010101010101010101010101010101010101010101010101010101010101010358",
    "20020202020202020202020202020202020202020202020202020202020202020204070558200303",
    "03030303030303030303030303030303030303030303030303030303030306826472656164677075",
    "626c69736807a20118640218c80881747773733a2f2f62726f6b65722e6578616d706c6509785a75",
    "726e3a6a657377723a773369643a653265652d6e673a64726166743a323032362d30372373756974",
    "652d76302d7832353531392d786368616368613230706f6c79313330352d686b64662d7368613235",
    "362d656432353531390a582009090909090909090909090909090909090909090909090909090909",
    "090909090b582002020202020202020202020202020202020202020202020202020202020202020d",
    "582042424242424242424242424242424242424242424242424242424242424242420e5840f567b6",
    "a64acf55e2bdbebebd0d912840fb0e36ec667d9adf4fee9431ca29f066e166d8ef5d532cdac43e66",
    "f48aa9f290efb2ee0f213b934f06ce96c07dec9f0a0f58208139770ea87d175f56a35466c34c7ecc",
    "cb8d8a91b4ee37a25df60f5b8fc9b39414815820db99fb9fd47d820d9d2c5eb6161bad29ef37cdb7",
    "2fa8ccd58297ddd4299e2452",
);
const CAP_ID_MULTI_BRANCH: &str = "0ead1b9dc791e30701304dddc475611b8fcc2e613be198883f47e331341e73d5";
const CAP_SECRET_MULTI_BRANCH: &str = concat!(
    "af010002582001010101010101010101010101010101010101010101010101010101010101010358",
    "20020202020202020202020202020202020202020202020202020202020202020204070558200303",
    "0303030303030303030303030303030303030303030303030303030303030681647265616407a201",
    "18640218c80881747773733a2f2f62726f6b65722e6578616d706c6509785a75726e3a6a65737772",
    "3a773369643a653265652d6e673a64726166743a323032362d30372373756974652d76302d783235",
    "3531392d786368616368613230706f6c79313330352d686b64662d7368613235362d656432353531",
    "390a582009090909090909090909090909090909090909090909090909090909090909090d582042",
    "424242424242424242424242424242424242424242424242424242424242420e58402d5a01bda4bc",
    "355ca314f053384ced6a5acc058e8c1ec279c4e2227090656ff469ed5a27fbcccafa1a6ec6d1d355",
    "dd9ab2c25bd4d216c47fbf50f97683a8b9091281a201582006060606060606060606060606060606",
    "06060606060606060606060606060606025820040404040404040404040404040404040404040404",
    "04040404040404040404041381a20158200606060606060606060606060606060606060606060606",
    "0606060606060606060258200a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    "0a0a0a0a14825820db99fb9fd47d820d9d2c5eb6161bad29ef37cdb72fa8ccd58297ddd4299e2452",
    "58201229908bf30bc20a00cd1161ebe8300074ff3ece639f0c72d3b2ba6f5b22fa24",
);
const CAP_WRAPPED_MULTI_BRANCH: &str = concat!(
    "a4010002582073b2d8b76aa9b53660032bc8f5d8bee3a3ae4e3b3a7fd49ade81f7347a34aa680358",
    "180c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c04590262786ab27c0fd16f90b4da53",
    "ad5ace8093c012d6d3fa3a1d57108f306ce7fa34d22d19b7cad6014c8ebba27b60b51f58e2c37e88",
    "d68f3ad3b8ccb81df7ad99eebd432a627d69aa99e420484fc148948d58902fe1ab2b7153f6f7d8e2",
    "0de40a7a3b563e24e3003d4f5fd61dbdf17a94f3316e002f510c33bea6ff500fa97b8f20fa3dd8e0",
    "5f87e4e1a5cbdf3660847a2a9c9de42fadb5ec7f063f728d78c25f651c64301904a69f63cc07418e",
    "407a9e74acf611f21fe8ddc386a4b908058281f4f1bd81ed2145724e3d49795520c44b7e1cb27fbc",
    "4e81e7002c0768d4f3ebf35f0799c9597c391bc625500463e837ada89df65a41e933b7bd7581ce68",
    "b9d66d153748fedabb607ac5e019565c99030bc43bd747898ac4c30f8bef61fea3e0b1d425ce3f76",
    "8d563700f5740c0427ee45f54f1f3df032b68b6536686a40923472c0cc0a427005ea6ca09e26b0da",
    "bd4294772259e608c532cbb0555fe5cbdae4512e4fe0a68f55dcca1b674203167a85fb839b2d3604",
    "3e64f27fc4dc2485692778e23b2c341d4e9c27d17350771b50f3bda91431e23ea228c7dbf8a9bb59",
    "29902774d75ecdc3230a1cd8731376bd2511823bc7b0bfff8071cba7c638d5988c216b9cceec48f1",
    "289aff6d4b7debf51160a764cb3cc3d4e2b348b3f716556f2ea2ee7086d21d33d324ae3f69314c34",
    "b5685b33ff3eb38179495adb591a4ddc636749e6fdd464cc924191dfeee8239cc75fedb5e931629c",
    "25980656b8eb9cc895564c0406880463dac04db9f1c30f34981c5a64e652f693cc17efaeb6de79a2",
    "b2c8aecf31db1210db0e7d28f05b5c26202f5f350647c848bb9faac3ec8705ee36f12eeca6bef2",
);

fn common() -> (Secret32, RepoId, BranchId, ObjectId, SecretSigningKey) {
    (
        Secret32([4u8; 32]),
        RepoId::from_bytes([1u8; 32]),
        BranchId::from_bytes([2u8; 32]),
        ObjectId::from_bytes([5u8; 32]),
        SecretSigningKey::from_seed([1u8; 32]),
    )
}

// Captured from object_vector(); block order is root, leaves, then internal nodes.
const OBJECT_NODE_PLAINTEXT: [(u64, &str); 3] = [
    (0, concat!(
        "a4010002020382a301582014141414141414141414141414141414141414141414141414141414141414140204035820",
        "b18c31722c613c29f513ee7339e9b525cb0d14e5db763dd26d747a5662ca9688a3015820151515151515151515151515",
        "1515151515151515151515151515151515151515020503582078543e0c773c75d838e9ac9204c9eb76d1d8d5db3ddba6",
        "aaa2587accd0a73cc6040a",
    )),
    (4, concat!(
        "a4010002010382a301582011111111111111111111111111111111111111111111111111111111111111110201035820",
        "170899a5ab5067f3b55ddd51c01392791b3a445fb85e0f8898a1e98fe554e10aa3015820121212121212121212121212",
        "1212121212121212121212121212121212121212020203582014c36f0502b6892d049e27390eeb071fefe0b328f94e6f",
        "b6d048d52ca3dec8460408",
    )),
    (5, concat!(
        "a4010002010381a301582013131313131313131313131313131313131313131313131313131313131313130203035820",
        "a50030debc5f04568153c378e7c08e455a5ca03eeca60b1c59d6e7eec13dfe790402",
    )),
];

const OBJECT_BLOCKS: [&str; 6] = [
    concat!(
        "a90100025820101010101010101010101010101010101010101010101010101010101010101003582005050505050505",
        "050505050505050505050505050505050505050505050505050400050606785a75726e3a6a657377723a773369643a65",
        "3265652d6e673a64726166743a323032362d30372373756974652d76302d7832353531392d786368616368613230706f",
        "6c79313330352d686b64662d7368613235362d6564323535313907581820202020202020202020202020202020202020",
        "202020202008590110cdb979c1af5ad6bf4459c8dbef7f214f99c0421d2f880a8875d846044f285fcc88d5f2511e8679",
        "6d61a6add07c7f3042f9c3a96fdcb35a6babe7fe38d3187391777a8b10c1203884f70efe10a7236edb1651deb0999e3b",
        "d4101e58f3fd0fc099308e41b7cccce134a52318bed20661f369fff7a9424f8c1740420637de102ad20f701078b134c2",
        "8b13a65a0cb25ee1f52483d54ad1706a019fcde5dafa6010df523aeb99da3596e9037738cf0b3d19bb7f9bcfb1c3b303",
        "2b8503dca360481681f5ca60b0817736b3c9fcae4db6ccb213d8848133ddad27a773b2c7118e7867da959768e153aa8d",
        "9285c2e4fdeb3bfee4b3725a074178177bec18dae448d939a7b0b543778a55bb19a9b1f6e92241822e09190100",
    ),
    concat!(
        "a90100025820111111111111111111111111111111111111111111111111111111111111111103582005050505050505",
        "050505050505050505050505050505050505050505050505050401050606785a75726e3a6a657377723a773369643a65",
        "3265652d6e673a64726166743a323032362d30372373756974652d76302d7832353531392d786368616368613230706f",
        "6c79313330352d686b64662d7368613235362d6564323535313907581821212121212121212121212121212121212121",
        "212121212108590110389a86a5f22ae7b9610872dff0dcefa5a4e77d7cdd2f0f69e3b340b5d71a1561e1e7bff8948892",
        "3afaaba1b4c1dbcfbd96ab3c2ee54f73a765823dcb7f31ec3e3027084f0522e5836b156e9c42c20fef09d79e75f19d9e",
        "12afe4269dfb5e680c4adf1278bacf30dff7dbe368e70a7b236d30c5b03bacbe0fb3b8da9582772ad8f6893a77c4b032",
        "3eafe97581734de10803027bf4d4f6588669afcf0d5d3180401684f090bd9cd7961fe7ee3ef378a6b438ff6beba47677",
        "3b0455540de92b10a630887e573561c9e142010212b370898ab87475d30dc5ef28ae36daaf5faae3e598babaacd9f8e4",
        "54359f4b7ca3aa7ed09817f18ddb227239d51c3d85ecfb9f58ab3043e8b47842c0ea98c2b20569c01e09190100",
    ),
    concat!(
        "a90100025820121212121212121212121212121212121212121212121212121212121212121203582005050505050505",
        "050505050505050505050505050505050505050505050505050402050606785a75726e3a6a657377723a773369643a65",
        "3265652d6e673a64726166743a323032362d30372373756974652d76302d7832353531392d786368616368613230706f",
        "6c79313330352d686b64662d7368613235362d6564323535313907581822222222222222222222222222222222222222",
        "222222222208590110f9c82dbff359f1167e286b95ed3c284c0c39e76a6220975b519d06158c64df425486e03b6b96b8",
        "b56a07a38a000e80798e46ea87c3b6f8d52f2708a497ebfc3ae63a349e2e04f75a4932abf1588dd9f347b8c765aadb77",
        "39e9ce9cd468d4e29c306141e320e3694eba5cb4f8c3920441b575eb96c216079cb28fcf3a33e6469a85b209c3a9e9a6",
        "eb117541b6eb948fc73e9570947a846ddd2d82b0141815521f4a649211b600c3024293a10bf0989fa4f0d3d9ce893ec0",
        "1642402748f71f83ae336928f60ec1cd15e8763109650b5aaa0356ab99d0a1aa10d335ddca4263b88539db899e594179",
        "a546a58bcc2befc7fa942f51d539fba20e4c0f883af83a30b6cba16bfebc13136b3f726aa629806b4509190100",
    ),
    concat!(
        "a90100025820131313131313131313131313131313131313131313131313131313131313131303582005050505050505",
        "050505050505050505050505050505050505050505050505050403050606785a75726e3a6a657377723a773369643a65",
        "3265652d6e673a64726166743a323032362d30372373756974652d76302d7832353531392d786368616368613230706f",
        "6c79313330352d686b64662d7368613235362d6564323535313907581823232323232323232323232323232323232323",
        "232323232308590110c441d1f95870b056e66a04dcea3dd6ee643f38c599921870c85b95ea92bac66f474593b9ab65f4",
        "6bae78417385dd31021766a8f9e5f53fe7c5cf95b3c24f317c1770c58ec878491f4163ca4696e46180a06efe655e77be",
        "349f2ca1107cf72253ddb0df01c00fa56b82f34a7cdd20250239b18aa486b23db7c9e5bf3f5ff72f3e9143e65a5628b6",
        "ff0a6f17232f70682dccb5ffc6cb62540755db907e21d6818cb10cba9ac8c3ef162776abd98c3a81f0721ed49cfae6cd",
        "fab095607987b02c7f50041cf4bc83824f6085de0ee97bd240f8c1c3862be4dd985b68c7b23a190b7a107a61093b946f",
        "dc8941f4df4930df5aaf09099879519e4de80fba234292af3221337c25e178bff276ad05f4e554667809190100",
    ),
    concat!(
        "a90100025820141414141414141414141414141414141414141414141414141414141414141403582005050505050505",
        "050505050505050505050505050505050505050505050505050404050606785a75726e3a6a657377723a773369643a65",
        "3265652d6e673a64726166743a323032362d30372373756974652d76302d7832353531392d786368616368613230706f",
        "6c79313330352d686b64662d7368613235362d6564323535313907581824242424242424242424242424242424242424",
        "24242424240859011014d383f3fd6fb278b3846e354345fc24883cf4306b419e6c2abea6fa3bd15672b5d5ba7eba539b",
        "d4d4a70b8bda52f01897820f5496eb01e2a1fd3730baf8c6916d5ab161c38465c2f7868a841786c25cd12a9731e8a73d",
        "42a4c603dc4bbc5712c3600908b156284ef3b92486e729bdd53472edb03bd173a0b52d9e21d4952a01cbd4f943cb3915",
        "3e81767888c8793644bf73918f1ab7be9ce2453400f3fa7be84a2265cfc0f167cfc4839faaf3271e387b5a985f2bdf52",
        "d634ed243d3319c7a5a80c1f26ea82e9f025383beebc7782fbd5a8872e1f279a9175658087c421d620769f80306f6a47",
        "0619ce17109513b4d6b78d9609e0e6897e0c6f3daead950fe42b7be3d6851ea2589f2cff3f56419d4409190100",
    ),
    concat!(
        "a90100025820151515151515151515151515151515151515151515151515151515151515151503582005050505050505",
        "050505050505050505050505050505050505050505050505050405050606785a75726e3a6a657377723a773369643a65",
        "3265652d6e673a64726166743a323032362d30372373756974652d76302d7832353531392d786368616368613230706f",
        "6c79313330352d686b64662d7368613235362d6564323535313907581825252525252525252525252525252525252525",
        "25252525250859011085363c56d71de13f311a4c6e9542a0f6244bd38a47b87fa24765a27d5c055ade00b8a962925a07",
        "62b46bda376f67a4f6c1f2a478f9430b8b373a9b78372973b4943f1ef41baa5602fc0774a3a2162aa01a85f6260ea2fb",
        "fe3fe4fd99c10912eefa587e5cf65f439b86a4dce076378de1570c06d0dad50cc2add51d1ef9cf7bcece21297dd46c04",
        "87e782df52cd0b60fe161df5522caf6d54eeb700c3d411b3f7709027e0c5330bb41bfacf603cfafb61ec696db175ba28",
        "92012c8b253611970e3773a7ad2e7661cabec2daf5e25f131589cfed1d0b96541d90da7616b655a78d2150201e1587c2",
        "aed8132a424ac955aeba5e2866835dd66104a1a0e1074688f89590c1fe5b2fd9409ec61e626114ee5b09190100",
    ),
];
const OBJECT_MERKLE_ROOT: &str = "d24ab0c7e767561b6ad84d42b3aaa44bac89b6ebe397e6929bb9ac6aceec90bf";

fn object_vector() -> (Secret32, BlockContext, SealedObject) {
    let (k, repo, branch, object, _admin) = common();
    let ctx = BlockContext {
        repo,
        branch,
        epoch: Epoch(7),
        kind: ObjectKind::Operation,
    };
    let mut indices = Vec::new();
    let sealed = seal_object_deterministic(
        &k,
        &ctx,
        &object,
        b"some quads",
        ObjectLayout {
            chunk_size: 4,
            arity: 2,
        },
        |index| {
            indices.push(index);
            let index = u8::try_from(index).unwrap();
            (
                BlockId::from_bytes([0x10 + index; 32]),
                [0x20 + index; AEAD_NONCE_LEN],
            )
        },
    )
    .unwrap();
    assert_eq!(indices, [1, 2, 3, 4, 5, 0]);
    (k, ctx, sealed)
}

#[test]
fn vector_object_node_plaintext() {
    let (k, ctx, sealed) = object_vector();
    // Pin both levels, including the short final subtree.
    for (index, expected) in OBJECT_NODE_PLAINTEXT {
        let node = sealed
            .blocks
            .iter()
            .find(|b| b.chunk_index == index)
            .unwrap();
        assert_eq!(hex::encode(open_block(&k, &ctx, node).unwrap()), expected);
    }
}

#[test]
fn vector_object_multiblock() {
    let (k, ctx, sealed) = object_vector();
    assert_eq!(sealed, object_vector().2);
    assert_eq!(sealed.block_count(), 6);
    for (block, expected) in sealed.blocks.iter().zip(OBJECT_BLOCKS) {
        assert_eq!(hex::encode(block.encode()), expected);
        let decoded =
            BlockEnvelope::decode(&hex::decode(expected).unwrap(), Limits::default()).unwrap();
        assert_eq!(decoded, *block);
    }
    assert_eq!(
        hex::encode(sealed.merkle_root().unwrap()),
        OBJECT_MERKLE_ROOT
    );
    assert_eq!(
        sealed.open(&k, &ctx, ObjectLimits::default()).unwrap(),
        b"some quads"
    );
}

#[test]
fn vector_key_schedule() {
    let (k, repo, branch, object, _admin) = common();
    let ok = object_key(&k, &repo, &branch, Epoch(7), &object);
    assert_eq!(hex::encode(ok), OBJECT_KEY);
    let bk = block_key(&ok, &BlockId::from_bytes([6u8; 32]), 0);
    assert_eq!(hex::encode(bk), BLOCK_KEY);
    let digest = read_secret_digest(&k, &repo, &branch, Epoch(7));
    assert_eq!(hex::encode(digest.as_bytes()), READ_SECRET_DIGEST);
}

#[test]
fn vector_capability_public_grant() {
    let (k, repo, branch, _object, admin) = common();
    let mut grant = base_grant(
        repo,
        branch,
        Epoch(7),
        TopicId::from_bytes([3u8; 32]),
        Validity { not_before: 100, not_after: 200 },
        vec!["wss://broker.example".to_string()],
    );
    grant.authority = vec![Authority::Read];
    grant.read_secret_digests = vec![read_secret_digest(&k, &repo, &branch, Epoch(7))];
    grant.cap_nonce = [0x11u8; 32]; // pin the otherwise-random nonce for a stable vector
    grant.sign(&admin);
    // cap_id is stable and matches the golden value.
    assert_eq!(hex::encode(grant.cap_id().as_bytes()), CAP_ID);
    // The signed grant verifies and round-trips through decode byte-for-byte.
    grant.verify(&admin.public()).unwrap();
    let bytes = grant.encode();
    let decoded =
        sparq_e2ee_ng::capability::PublicGrant::decode(&bytes, Limits::default()).unwrap();
    assert_eq!(decoded.encode(), bytes);
    assert_eq!(decoded.cap_id(), grant.cap_id());
}

#[test]
fn vector_block_envelope_commit_id() {
    let (k, repo, branch, object, _admin) = common();
    let ctx = BlockContext { repo, branch, epoch: Epoch(7), kind: ObjectKind::Operation };
    let env = seal_block(
        &k,
        &ctx,
        &object,
        &BlockId::from_bytes([6u8; 32]),
        0,
        1,
        [7u8; AEAD_NONCE_LEN],
        b"some quads",
    )
    .unwrap();
    // Deterministic ciphertext => stable CommitId over the encrypted envelope.
    assert_eq!(hex::encode(env.commit_id().as_bytes()), COMMIT_ID_OF_BLOCK);
    // And it opens back to the plaintext.
    assert_eq!(
        sparq_e2ee_ng::envelope::open_block(&k, &ctx, &env).unwrap(),
        b"some quads"
    );
}

#[test]
fn vector_commit_plaintext_verifies() {
    let (_k, repo, branch, object, _admin) = common();
    let author = SecretSigningKey::from_seed([3u8; 32]);
    let mut commit = Commit {
        repo,
        branch,
        epoch: Epoch(7),
        parents: vec![CommitId::from_bytes([8u8; 32])],
        author: AuthorKeyId::from_bytes([0u8; 32]),
        clock: 42,
        crdt_kind: "or-set-quads-v0".to_string(),
        operations: vec![ObjectRoot::from_bytes(*object.as_bytes())],
        snapshot: None,
        author_sig: None,
    };
    commit.sign(&author);
    let bytes = commit.encode();
    // Round-trips byte-for-byte and re-verifies.
    let decoded = Commit::decode(&bytes, Limits::default()).unwrap();
    assert_eq!(decoded.encode(), bytes);
    decoded.verify().unwrap();
}

#[test]
fn vector_epoch_transition_verifies() {
    let (_k, repo, branch, _object, admin) = common();
    let mut t = EpochTransition {
        repo,
        branch,
        old_epoch: Epoch(7),
        new_epoch: Epoch(8),
        old_topic: TopicId::from_bytes([3u8; 32]),
        new_topic: TopicId::from_bytes([4u8; 32]),
        new_publishers: vec![SecretSigningKey::from_seed([2u8; 32]).public().to_bytes()],
        history_policy: HistoryPolicy::ForwardOnly,
        new_read_secret_digest: read_secret_digest(
            &Secret32([10u8; 32]),
            &repo,
            &branch,
            Epoch(8),
        ),
        admin_sig: None,
    };
    t.sign(&admin).unwrap();
    let bytes = t.encode();
    assert_eq!(hex::encode(&bytes), EPOCH_TRANSITION);
    let decoded = EpochTransition::decode(&bytes, Limits::default()).unwrap();
    assert_eq!(decoded.encode(), bytes);
    decoded.verify(&admin.public()).unwrap();
}

#[test]
fn vector_wrapped_secret_unwraps() {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let w = wrap_with(
        [11u8; 32],
        [12u8; AEAD_NONCE_LEN],
        &recipient.public(),
        b"K_read",
        b"purpose:cap",
    )
    .unwrap();
    let bytes = w.encode();
    let decoded = WrappedSecret::decode(&bytes, Limits::default()).unwrap();
    assert_eq!(decoded.encode(), bytes);
    assert_eq!(
        sparq_e2ee_ng::wrap::unwrap(&recipient, &decoded, b"purpose:cap").unwrap(),
        b"K_read"
    );
}

#[test]
fn vector_secret_capability_roundtrips() {
    let (_k, repo, branch, _object, admin) = common();
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let mut write = Capability::new_write(
        base_grant(
            repo,
            branch,
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        ),
        Secret32([9u8; 32]),
        &publisher,
    )
    .unwrap();
    write.grant.cap_nonce = [0x42; 32];
    write.grant.sign(&admin);

    let bytes = write.encode_secret();
    assert_eq!(hex::encode(&bytes), CAP_SECRET);
    let decoded = Capability::decode_secret(&bytes, &admin.public(), Limits::default()).unwrap();
    assert_eq!(decoded.encode_secret(), bytes);
    decoded.grant.verify(&admin.public()).unwrap();
    assert_eq!(decoded.read_secret.as_ref().unwrap().expose(), &[9u8; 32]);
}

#[test]
fn vector_multi_branch_secret_capability() {
    let (_k, repo, branch, _object, admin) = common();
    let branch2 = BranchId::from_bytes([6u8; 32]);
    let mut grant = base_grant(
        repo,
        branch,
        Epoch(7),
        TopicId::from_bytes([3u8; 32]),
        Validity { not_before: 100, not_after: 200 },
        vec!["wss://broker.example".to_string()],
    );
    grant
        .set_branch_scope(vec![
            ScopedBranch { branch, topic: TopicId::from_bytes([3u8; 32]) },
            ScopedBranch { branch: branch2, topic: TopicId::from_bytes([4u8; 32]) },
        ])
        .unwrap();
    grant.cap_nonce = [0x42; 32];
    let secrets = vec![
        BranchReadSecret { branch, secret: Secret32([9u8; 32]) },
        BranchReadSecret { branch: branch2, secret: Secret32([10u8; 32]) },
    ];
    let mut read = Capability::new_read_set(grant, secrets).unwrap();
    read.grant.sign(&admin);
    assert_eq!(hex::encode(read.encode_secret()), CAP_SECRET_MULTI_BRANCH);
    assert_eq!(hex::encode(read.grant.cap_id().as_bytes()), CAP_ID_MULTI_BRANCH);

    // The pinned wrapping opens to the same capability.
    let wrapped =
        WrappedSecret::decode(&hex::decode(CAP_WRAPPED_MULTI_BRANCH).unwrap(), Limits::default())
            .unwrap();
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let opened = unwrap_capability(&recipient, &wrapped, &admin.public(), Limits::default()).unwrap();
    assert_eq!(opened.grant, read.grant);
    assert_eq!(opened.read_secret_for(&branch).unwrap().expose(), &[9u8; 32]);
    assert_eq!(opened.read_secret_for(&branch2).unwrap().expose(), &[10u8; 32]);
}
