use super::*;
use crate::{SecretKey, WrappedKey};
use proptest::prelude::*;

/// Hands out the same data key each time, so that a stream is reproducible. Unwrapping does
/// not look at the context: what a test finds is noticed by the stream itself.
struct Fixed;

#[async_trait::async_trait]
impl KeyProvider for Fixed {
    fn id(&self) -> &str {
        "fixed"
    }

    async fn generate_data_key(&self, _: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
        let wrapped = WrappedKey {
            provider_id: "fixed".into(),
            kek_id: "kek".into(),
            bytes: vec![1; 40],
        };
        Ok((SecretKey::from_bytes([7; 32]), wrapped))
    }

    async fn unwrap(&self, _: &WrappedKey, _: &KeyContext) -> Result<SecretKey> {
        Ok(SecretKey::from_bytes([7; 32]))
    }

    fn check_kek(&self, _: &WrappedKey) -> Result<()> {
        Ok(())
    }
}

fn context(name: &str) -> KeyContext {
    KeyContext {
        pod: "https://pods.example/".into(),
        scheme: format!("snapshot/{name}"),
    }
}

fn plain(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at % 251) as u8).collect()
}

/// Every call sees a future that is ready at once.
fn now<T>(future: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread();
    { runtime }.build().unwrap().block_on(future)
}

fn seal(name: &str, plain: &[u8], piece: usize) -> (Vec<u8>, [u8; 32]) {
    let (context, mut sealed) = (context(name), Vec::new());
    let mut sealer = now(StreamSealer::new(&Fixed, &context, &mut sealed)).unwrap();
    for piece in plain.chunks(piece) {
        sealer.push(piece, &mut sealed).unwrap();
    }
    let digest = sealer.finish(&mut sealed).unwrap();
    (sealed, digest)
}

fn open(name: &str, sealed: &[u8], piece: usize) -> Result<(Vec<u8>, [u8; 32])> {
    let header = StreamHeader::read(sealed)?.ok_or(Error::MalformedInput)?;
    let mut opener = now(StreamOpener::new(&Fixed, &context(name), &header))?;
    let mut plain = Vec::new();
    for piece in sealed[header.length()..].chunks(piece) {
        opener.push(piece, &mut plain)?;
    }
    let digest = opener.finish(&mut plain)?;
    Ok((plain, digest))
}

/// The header and the sealed chunks of a stream.
fn parts(sealed: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let length = StreamHeader::read(sealed).unwrap().unwrap().length();
    let (header, chunks) = sealed.split_at(length);
    let chunks = chunks.chunks(SEALED_CHUNK).map(<[u8]>::to_vec).collect();
    (header.to_vec(), chunks)
}

fn joined(header: &[u8], chunks: &[&[u8]]) -> Vec<u8> {
    [&[header], chunks].concat().concat()
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let digest = digest::digest(&digest::SHA256, bytes);
    digest.as_ref().try_into().unwrap()
}

#[test]
fn a_stream_of_any_length_comes_back() {
    for length in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 5] {
        let bytes = plain(length);
        let (sealed, digest) = seal("a", &bytes, 10_000);
        assert_eq!(digest, sha256(&sealed));
        // One chunk is the last one, also when it is full or the only one.
        let chunks = length.div_ceil(CHUNK).max(1);
        assert_eq!(parts(&sealed).1.len(), chunks, "{length}");
        assert_eq!(open("a", &sealed, 9_999), Ok((bytes, digest)), "{length}");
    }
}

#[test]
fn the_format_is_the_documented_one() {
    let json = include_str!("../../tests/vectors/s1.json");
    let json: serde_json::Value = serde_json::from_str(json).unwrap();
    for vector in json["vectors"].as_array().unwrap() {
        let length = vector["plain_length"].as_u64().unwrap() as usize;
        let (sealed, digest) = seal("a", &plain(length), CHUNK);
        let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(sealed.len() as u64, vector["sealed_length"], "{length}");
        assert_eq!(digest, vector["sealed_sha256"], "{length}");
    }
}

#[test]
fn whatever_is_changed_is_noticed() {
    let failed = Err(Error::AuthenticationFailed);
    let (sealed, _) = seal("a", &plain(3 * CHUNK), CHUNK);
    let (header, chunks) = parts(&sealed);
    let [first, second, last] = [&chunks[0][..], &chunks[1][..], &chunks[2][..]];
    let cases = [
        ("an end is missing", vec![first, second]),
        ("only the first chunk", vec![first]),
        ("another order", vec![second, first, last]),
        ("a chunk is left out", vec![first, last]),
        ("a chunk twice", vec![first, first, second, last]),
        ("something follows", vec![first, second, last, last]),
        (
            "the last bytes are missing",
            vec![first, second, &last[..100]],
        ),
        ("no chunks", vec![]),
        ("less than a tag", vec![&last[..5]]),
    ];
    for (name, chunks) in cases {
        let opened = open("a", &joined(&header, &chunks), CHUNK);
        assert_eq!(opened, failed, "{name}");
    }
    // The key would open both, but the names differ.
    assert_eq!(open("b", &sealed, CHUNK), failed);
    let mut other = context("a");
    other.pod.push('b');
    let header = StreamHeader::read(&sealed).unwrap().unwrap();
    let mut opener = now(StreamOpener::new(&Fixed, &other, &header)).unwrap();
    let opened = opener.push(&sealed[header.length()..], &mut Vec::new());
    assert_eq!(opened, Err(Error::AuthenticationFailed));
}

#[test]
fn nothing_goes_on_after_an_error() {
    let (sealed, _) = seal("a", &plain(2 * CHUNK), CHUNK);
    let (header, chunks) = parts(&sealed);
    let header = StreamHeader::read(&header).unwrap().unwrap();
    let mut opener = now(StreamOpener::new(&Fixed, &context("a"), &header)).unwrap();
    let mut plain = Vec::new();
    let mut damaged = chunks[0].clone();
    damaged[7] ^= 1;
    // The chunk is only opened when it is known not to be the last.
    opener.push(&damaged, &mut plain).unwrap();
    let failed = Err(Error::AuthenticationFailed);
    assert_eq!(opener.push(&chunks[1], &mut plain), failed);
    // Without this, a stream without its first chunk would seem complete.
    opener.waiting.clear();
    assert_eq!(opener.push(&chunks[1], &mut plain), Ok(()));
    assert_eq!(opener.finish(&mut plain), failed.map(|()| [0; 32]));
    assert!(plain.is_empty());
}

#[test]
fn a_header_is_read_as_soon_as_it_is_there() {
    let (sealed, _) = seal("a", b"text", CHUNK);
    let length = StreamHeader::read(&sealed).unwrap().unwrap().length();
    for less in 0..length {
        assert!(StreamHeader::read(&sealed[..less]).unwrap().is_none());
    }
    let header = StreamHeader::read(&sealed[..length]).unwrap().unwrap();
    assert_eq!(header.wrapped_key().kek_id, "kek");

    let changed = |at: usize, byte: u8| {
        let mut sealed = sealed.clone();
        sealed[at] = byte;
        StreamHeader::read(&sealed).map(drop)
    };
    assert_eq!(changed(3, b'B'), Err(Error::MalformedInput));
    assert_eq!(changed(4, 2), Err(Error::UnsupportedVersion));
    // It is not worth waiting for a header of many megabytes.
    assert_eq!(changed(6, 2), Err(Error::MalformedInput));
    // The wrapped key does not end where the header does.
    assert_eq!(changed(8, sealed[8] - 1), Err(Error::MalformedInput));
}

#[test]
fn an_unusable_key_service_ends_it() {
    struct Away(usize);
    #[async_trait::async_trait]
    impl KeyProvider for Away {
        fn id(&self) -> &str {
            "away"
        }
        async fn generate_data_key(&self, at: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
            let (key, mut wrapped) = Fixed.generate_data_key(at).await?;
            wrapped.bytes = vec![0; self.0];
            Ok((key, wrapped))
        }
        async fn unwrap(&self, _: &WrappedKey, _: &KeyContext) -> Result<SecretKey> {
            Err(Error::ReleaseDenied)
        }
        fn check_kek(&self, _: &WrappedKey) -> Result<()> {
            Ok(())
        }
    }
    let (sealed, _) = seal("a", b"text", CHUNK);
    let header = StreamHeader::read(&sealed).unwrap().unwrap();
    let opener = now(StreamOpener::new(&Away(0), &context("a"), &header));
    assert_eq!(opener.map(drop), Err(Error::ReleaseDenied));
    // No reader would take this header.
    let (context, mut sealed) = (context("a"), Vec::new());
    let sealer = now(StreamSealer::new(&Away(1 << 16), &context, &mut sealed));
    assert_eq!(sealer.map(drop), Err(Error::InputTooLong));
    assert!(sealed.is_empty());
}

#[test]
fn keys_and_text_are_not_in_debug_output() {
    let (sealed, _) = seal("a", b"text", CHUNK);
    let header = StreamHeader::read(&sealed).unwrap().unwrap();
    let sealer = now(StreamSealer::new(&Fixed, &context("a"), &mut Vec::new()));
    let opener = now(StreamOpener::new(&Fixed, &context("a"), &header));
    let shown = format!("{:?} {:?}", sealer.unwrap(), opener.unwrap());
    assert_eq!(shown, "StreamSealer([REDACTED]) StreamOpener([REDACTED])");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// How the bytes are cut into pieces makes no difference.
    #[test]
    fn pieces_make_no_difference(
        length in 0..3 * CHUNK,
        first in 1..2 * CHUNK,
        second in 1..2 * SEALED_CHUNK,
    ) {
        let bytes = plain(length);
        let (sealed, digest) = seal("a", &bytes, first);
        prop_assert_eq!(&sealed, &seal("a", &bytes, CHUNK).0);
        prop_assert_eq!(open("a", &sealed, second), Ok((bytes, digest)));
    }

    #[test]
    fn a_changed_byte_is_noticed(at in any::<prop::sample::Index>(), bit in 0..8u8) {
        let (mut sealed, _) = seal("a", &plain(CHUNK + 100), CHUNK);
        let header = StreamHeader::read(&sealed).unwrap().unwrap().length();
        let at = header + at.index(sealed.len() - header);
        sealed[at] ^= 1u8 << bit;
        prop_assert_eq!(open("a", &sealed, CHUNK), Err(Error::AuthenticationFailed));
    }

    #[test]
    fn a_header_never_panics(mut bytes in prop::collection::vec(any::<u8>(), 0..200), known: bool) {
        if known {
            bytes.splice(..0, *b"SQLS\x01\0\0\0");
        }
        let _ = StreamHeader::read(&bytes);
    }
}
