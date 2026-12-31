//! Resolution of relative IRIs, with the results of N3.js.

/// The base IRI of a document, with the parts that relative IRIs need.
#[derive(Clone, Default)]
pub(crate) struct Base {
    pub(crate) iri: Vec<u8>,
    path: Vec<u8>,
    root: Vec<u8>,
    scheme: Vec<u8>,
    path_has_dots: bool,
    /// The numbers of the IRI and of its path as starts of long IRIs.
    pub(crate) starts: [Option<u32>; 2],
}

fn position(text: &[u8], byte: u8) -> Option<usize> {
    text.iter().position(|&b| b == byte)
}

/// The length of the scheme at the start of the IRI, with its colon.
fn scheme(iri: &[u8]) -> Option<usize> {
    if !iri.first()?.is_ascii_alphabetic() {
        return None;
    }
    let length = iri
        .iter()
        .position(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'+' | b'.' | b'-'))?;
    (iri[length] == b':').then_some(length + 1)
}

/// Whether the text has a path segment that is only one or two dots.
fn has_dots(text: &[u8]) -> bool {
    let ends = |at: usize| text.get(at).is_none_or(|b| matches!(b, b'/' | b'?' | b'#'));
    let starts = |at: usize| at == 0 || text[at - 1] == b'/';
    text.iter().enumerate().any(|(at, &b)| {
        b == b'.' && starts(at) && (ends(at + 1) || text[at + 1] == b'.' && ends(at + 2))
    })
}

impl Base {
    pub(crate) fn new(iri: &[u8]) -> Self {
        if iri.is_empty() {
            return Base::default();
        }
        let iri = &iri[..position(iri, b'#').unwrap_or(iri.len())];
        let path = &iri[..position(iri, b'?').unwrap_or(iri.len())];
        let scheme = &iri[..scheme(iri).unwrap_or(0)];
        let rest = &iri[scheme.len()..];
        let authority = rest.starts_with(b"//").then(|| {
            2 + rest[2..]
                .iter()
                .position(|b| matches!(b, b'/' | b'?' | b'#'))
                .unwrap_or(rest.len() - 2)
        });
        let root = &iri[..scheme.len() + authority.unwrap_or(0)];
        let after_root = iri.get(root.len());
        let mut base = if position(iri, b'/').is_none() {
            iri.to_vec()
        } else {
            path[..path.iter().rposition(|&b| b == b'/').map_or(0, |at| at + 1)].to_vec()
        };
        // With an authority and no path, relative IRIs start at the root.
        if authority.is_some() && matches!(after_root, None | Some(b'?')) {
            base = [root, b"/"].concat();
        }
        Base {
            iri: iri.to_vec(),
            path_has_dots: has_dots(&base),
            path: base,
            root: root.to_vec(),
            scheme: scheme.to_vec(),
            starts: [None; 2],
        }
    }

    /// The part of the base, and which one, that comes before the IRI if both just go together.
    pub(crate) fn start(&self, iri: &[u8]) -> Option<(usize, &[u8])> {
        match iri {
            [] | [b'#', ..] => Some((0, &self.iri)),
            [b'?' | b'/', ..] => None,
            _ if self.path_has_dots || has_dots(iri) => None,
            _ if iri.iter().find(|b| matches!(b, b'/' | b':')) == Some(&b':') => None,
            _ => Some((1, &self.path)),
        }
    }

    /// Appends the resolved IRI. False if a relative IRI cannot have this form.
    pub(crate) fn resolve(&self, iri: &[u8], out: &mut Vec<u8>) -> bool {
        match iri {
            [] => out.extend_from_slice(&self.iri),
            [b'#', ..] => {
                out.extend_from_slice(&self.iri);
                out.extend_from_slice(iri);
            }
            [b'?', ..] => {
                let query = position(&self.iri, b'?').unwrap_or(self.iri.len());
                out.extend_from_slice(&self.iri[..query]);
                out.extend_from_slice(iri);
            }
            [b'/', b'/', ..] if self.scheme.is_empty() => {
                // The colon marks where the authority starts.
                let resolved = remove_dots(&[b":", iri].concat());
                out.extend_from_slice(&resolved[1..]);
            }
            [b'/', b'/', ..] => {
                out.extend_from_slice(&remove_dots(&[&self.scheme, iri].concat()));
            }
            [b'/', ..] => {
                out.extend_from_slice(&self.root);
                out.extend_from_slice(&remove_dots(iri));
            }
            _ => {
                // The first segment of a relative path cannot have a colon.
                let segment = iri.iter().position(|b| matches!(b, b'/' | b':'));
                if segment.is_some_and(|at| iri[at] == b':') {
                    return false;
                }
                let path_end = iri
                    .iter()
                    .position(|b| matches!(b, b'?' | b'#'))
                    .map_or(iri.len(), |at| at + 1);
                if self.path_has_dots || has_dots(&iri[..path_end]) {
                    out.extend_from_slice(&remove_dots(&[&self.path, iri].concat()));
                } else {
                    out.extend_from_slice(&self.path);
                    out.extend_from_slice(iri);
                }
            }
        }
        true
    }
}

pub(crate) fn is_absolute(iri: &[u8]) -> bool {
    scheme(iri).is_some()
}

/// Removes the segments `.` and `..` from the path of the IRI.
fn remove_dots(iri: &[u8]) -> Vec<u8> {
    if !has_dots(iri) {
        return iri.to_vec();
    }
    let at = |i: isize| usize::try_from(i).ok().and_then(|i| iri.get(i)).copied();
    let ends = |b: Option<u8>| matches!(b, None | Some(b'?' | b'#'));
    let length = iri.len() as isize;
    let mut result: Vec<u8> = Vec::with_capacity(iri.len());
    let (mut i, mut path_start, mut segment_start) = (-1isize, -1isize, 0usize);
    // An imaginary slash before the IRI, so that a leading `./` is a segment too.
    let mut next = Some(b'/');
    while i < length {
        match next {
            // The path starts with the first slash after the authority.
            Some(b':') if path_start < 0 => {
                i += 1;
                if at(i) == Some(b'/') {
                    i += 1;
                    if at(i) == Some(b'/') {
                        path_start = i + 1;
                        while path_start < length
                            && !matches!(at(path_start), Some(b'/' | b'?' | b'#'))
                        {
                            i = path_start;
                            path_start = i + 1;
                        }
                    }
                }
            }
            Some(b'?' | b'#') => i = length,
            Some(b'/') if at(i + 1) == Some(b'.') => {
                i += 1;
                next = at(i + 1);
                if next == Some(b'/') {
                    result.extend_from_slice(&iri[segment_start..(i - 1).max(0) as usize]);
                    segment_start = (i + 1) as usize;
                } else if ends(next) {
                    result.extend_from_slice(&iri[segment_start..i as usize]);
                    result.extend_from_slice(&iri[(i + 1) as usize..]);
                    return result;
                } else if next == Some(b'.') {
                    i += 1;
                    next = at(i + 1);
                    if next == Some(b'/') || ends(next) {
                        let end = (i - 2).max(0) as usize;
                        if segment_start < end {
                            result.extend_from_slice(&iri[segment_start..end]);
                        }
                        // The parent segment goes too, but never the authority.
                        let parent = result.iter().rposition(|&b| b == b'/');
                        let parent = parent.map_or(-1, |at| at as isize);
                        if parent >= path_start {
                            result.truncate(parent.max(0) as usize);
                        }
                        if next != Some(b'/') {
                            result.push(b'/');
                            result.extend_from_slice(&iri[(i + 1) as usize..]);
                            return result;
                        }
                        segment_start = (i + 1) as usize;
                    }
                }
            }
            _ => {}
        }
        i += 1;
        next = at(i);
    }
    result.extend_from_slice(&iri[segment_start.min(iri.len())..]);
    result
}
