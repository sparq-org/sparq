//! An error points at the word that is wrong, or at the end of a document that stops too
//! early. Every word and sign of the syntax is tried.

mod common;

use common::keywords;
use sparq_shaclc::{parse, Profile, ShaclcError};

const GRAMMAR: &str = include_str!("../grammar/shaclc12ext.shuttle");

fn read(text: &str, profile: Profile) -> Result<(), ShaclcError> {
    parse(text, "http://example.org/", profile).map(drop)
}

/// A document with every word and sign that `profile` has, one blank between any two.
fn document(profile: Profile) -> String {
    let mut doc = "BASE <http://example.org/a> IMPORTS <b> PREFIX ex: <http://example.org/ns#> \
        shape ex:S -> ex:C ex:D { ex:p / ^ ex:q | ( ex:r ? ) * / ex:s + [ 0 .. * ] [ 1 .. 2 ] \
        ! @ <S> | @ <T> | { ! in = [ 'a' 1.5 <<( ex:a ex:b ex:c )>> ] | in = 1 . } . } \
        shapeClass ex:T { "
        .to_owned();
    let mut elsewhere = Vec::new();
    for word in keywords(GRAMMAR) {
        let places = [
            format!("{word} = 1 . "),
            format!("ex:p {word} = 1 . "),
            format!("ex:p {word} . "),
            format!("in = {word} . "),
        ];
        let before = doc.len();
        for place in places {
            if read(&format!("PREFIX ex: <u:> shape <x> {{ {place} }}"), profile).is_ok() {
                doc += &place;
            }
        }
        if doc.len() == before {
            elsewhere.push(word);
        }
    }
    doc += "} ";
    if profile == Profile::Extended {
        doc += "shape ex:U ; ex:p 1 , [ ex:q ( 1 2 ) ] ; a ex:T { ex:p % ex:q 1 , 2 ; a 1 % . } \
            ex:a a ex:b , [ ex:p 1 ] ; ex:q ( 1 ) .";
    }
    // `a` is extended syntax, the two directions are parts of language tags.
    elsewhere.retain(|word| !["a", "ltr", "rtl"].contains(&word.as_str()));
    assert_eq!(
        elsewhere,
        ["BASE", "IMPORTS", "PREFIX", "shape", "shapeClass"]
    );
    doc
}

/// Asserts that `text` is refused at its byte `place`, all of it on one line.
fn is_refused_at(text: &str, place: usize, profile: Profile) {
    let e = read(text, profile).expect_err(text);
    assert_eq!((e.line, e.column), (1, place + 1), "{e} ({profile:?})\n{text}");
}

#[test]
fn an_error_points_at_the_wrong_word_or_at_the_end() {
    for profile in [Profile::Strict, Profile::Extended] {
        let doc = document(profile);
        read(&doc, profile).unwrap_or_else(|e| panic!("{e}\n{doc}"));
        let words = keywords(GRAMMAR);
        let mut depth = 0;
        let mut start = 0;
        for word in doc.split_inclusive(' ') {
            let word = word.trim_end();
            let end = start + word.len();
            // Every document that stops inside a shape is incomplete, wherever that is.
            depth += word.matches('{').count();
            depth -= word.matches('}').count();
            if depth > 0 {
                is_refused_at(&doc[..end], end, profile);
            }
            let is_name_or_value = word.contains([':', '<', '\'']) && word != "<<("
                || word.starts_with(|c: char| c.is_ascii_digit());
            if !is_name_or_value {
                // No blank is needed between words: `shapeClas` is `shape` and a wrong word.
                let shorter = words
                    .iter()
                    .filter(|other| word[..word.len() - 1].starts_with(*other))
                    .map(|other| other.len())
                    .max();
                let place = start + shorter.unwrap_or(0);
                let wrong = format!("{}&{}", &doc[..end - 1], &doc[end..]);
                is_refused_at(&wrong, place, profile);
                if word.len() > 1 && word != ".." {
                    is_refused_at(&doc[..end - 1], place, profile);
                }
            }
            start = end + 1;
        }
    }
}
