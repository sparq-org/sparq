//! Tokenize Rust without expanding macros or building the workspace.
use proc_macro2::{Delimiter, TokenStream, TokenTree as T};
use std::io::{self, Read};

fn ident(t: &T, name: &str) -> bool {
    matches!(t, T::Ident(id) if id == name || id.to_string().strip_prefix("r#") == Some(name))
}

fn punct(t: &T, ch: char) -> bool {
    matches!(t, T::Punct(p) if p.as_char() == ch)
}

fn args(group: &proc_macro2::Group) -> Vec<T> {
    group.stream().into_iter().collect()
}

// A group is a single token, so commas in nested predicates never split
// cfg_attr's first argument. Only inspect predicates, not attribute payloads.
fn predicate(tokens: &[T], used: &mut Vec<(usize, String)>) {
    for term in tokens.split(|t| punct(t, ',')) {
        let Some(key) = term.first() else { continue };
        let line = key.span().start().line;
        if ident(key, "feature") {
            if let [_, eq, T::Literal(lit)] = term {
                if punct(eq, '=') {
                    // syn decodes raw delimiters, escapes and continuations.
                    let value = syn::parse_str::<syn::LitStr>(&lit.to_string())
                        .unwrap()
                        .value();
                    if matches!(value.as_str(), "log" | "earl-reporting") {
                        used.push((line, value));
                    }
                }
            }
        } else if ident(key, "kani") || ident(key, "sparq_backing") {
            used.push((
                line,
                if ident(key, "kani") {
                    "kani"
                } else {
                    "sparq_backing"
                }
                .into(),
            ));
        } else if let [_, T::Group(group)] = term {
            predicate(&args(group), used);
        }
    }
}

fn attribute(tokens: &[T], used: &mut Vec<(usize, String)>) {
    if let [name, T::Group(group)] = tokens {
        if ident(name, "cfg") {
            predicate(&args(group), used);
        } else if ident(name, "cfg_attr") {
            let parts = args(group);
            let mut fields = parts.split(|t| punct(t, ','));
            predicate(fields.next().unwrap(), used);
            for attr in fields {
                attribute(attr, used);
            }
        }
    }
}

fn walk(tokens: &[T], used: &mut Vec<(usize, String)>) {
    for (i, token) in tokens.iter().enumerate() {
        let T::Group(group) = token else { continue };
        let before = &tokens[..i];
        let inner = args(group);
        if group.delimiter() == Delimiter::Bracket
            && (matches!(before, [.., hash] if punct(hash, '#'))
                || matches!(before, [.., hash, bang] if punct(hash, '#') && punct(bang, '!')))
        {
            attribute(&inner, used);
        }
        if matches!(before, [.., name, bang] if ident(name, "cfg") && punct(bang, '!')) {
            predicate(&inner, used);
        }
        // Include literal attributes inside macro definitions and invocations.
        walk(&inner, used);
    }
}

fn scan(source: &str) -> Vec<(usize, String)> {
    let mut used = vec![];
    let stream: TokenStream = source.parse().expect("cannot tokenize Rust input");
    walk(&stream.into_iter().collect::<Vec<_>>(), &mut used);
    used
}

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let mut failed = false;
    for (index, path) in input.split_terminator('\0').enumerate() {
        let source = std::fs::read_to_string(path).unwrap();
        if !["kani", "sparq_backing", "feature"]
            .iter()
            .any(|s| source.contains(s))
        {
            continue;
        }
        let result = std::panic::catch_unwind(|| scan(&source));
        match result {
            Ok(used) => {
                for (line, name) in used {
                    println!("{index} {line} {name}");
                }
            }
            Err(_) => {
                eprintln!("{path}: could not inspect conditional compilation");
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_syntax() {
        let uses = scan(
            r###"
            #[cfg(feature = r"log")]
            #[cfg(all(unix, any(feature /* name */ = r##"earl-reporting"##)))]
            const X: bool = cfg!(feature = "l\x6fg");
        "###,
        );
        assert_eq!(
            uses,
            [
                (2, "log".into()),
                (3, "earl-reporting".into()),
                (4, "log".into())
            ]
        );
    }

    #[test]
    fn ignore_comments_strings_and_non_predicates() {
        assert!(scan(
            r###"
            // #[cfg(kani)]
            /* /* nested */ #[cfg(feature = "log")] */
            /// cfg!(kani)
            const S: &str = r#"#[cfg(kani)]"#;
            #[cfg_attr(test, allow(kani), doc = "cfg!(kani)")]
            #[cfg(target_feature = "log")]
        "###
        )
        .is_empty());
    }

    #[test]
    fn nested_attributes_and_macros() {
        let uses = scan(
            r###"
            #![cfg_attr(any(test, kani), cfg_attr(unix, cfg(feature = "log")))]
            macro_rules! m { () => { #[cfg(not(sparq_backing = "mapped"))] fn x() {} } }
            cfg_if! { if #[cfg(r#kani)] {} }
            let _ = cfg ! { all(kani, test) };
        "###,
        );
        assert_eq!(
            uses,
            [
                (2, "kani".into()),
                (2, "log".into()),
                (3, "sparq_backing".into()),
                (4, "kani".into()),
                (5, "kani".into())
            ]
        );
    }
}
