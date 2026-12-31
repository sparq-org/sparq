//! The functions of SPARQL that are called by a keyword (SPARQ-PATCHES.md §27).

use crate::algebra::{Expression, Function};
#[cfg(feature = "sparql-12")]
use crate::term::NamedNode;
use Build::{Coalesce, If, Is, SameTerm};

/// A function with ordinary arguments. `BOUND`, `EXISTS` and the aggregates have rules of
/// their own in the grammar.
pub(crate) struct BuiltIn {
    name: &'static str,
    least: usize,
    most: usize,
    build: Build,
}

enum Build {
    Is(Function),
    If,
    Coalesce,
    SameTerm,
    #[cfg(feature = "sparql-12")]
    Multiplicity,
    #[cfg(not(all(feature = "sparql-12", feature = "sep-0002")))]
    Missing(&'static str),
}

const fn f(name: &'static str, least: usize, most: usize, build: Build) -> BuiltIn {
    BuiltIn {
        name,
        least,
        most,
        build,
    }
}

/// A function that needs a feature of this crate.
macro_rules! with {
    ($feature:literal, $name:literal, $count:literal, $build:expr, $language:literal) => {{
        #[cfg(feature = $feature)]
        {
            f($name, $count, $count, $build)
        }
        #[cfg(not(feature = $feature))]
        {
            f(
                $name,
                0,
                usize::MAX,
                Build::Missing(concat!(
                    "The ",
                    $name,
                    " function is only available in ",
                    $language
                )),
            )
        }
    }};
}
macro_rules! new {
    ($name:literal, $count:literal, $build:expr) => {
        with!("sparql-12", $name, $count, $build, "SPARQL 1.2")
    };
}

static BUILT_IN: [BuiltIn; 62] = [
    f("STR", 1, 1, Is(Function::Str)),
    f("LANG", 1, 1, Is(Function::Lang)),
    f("LANGMATCHES", 2, 2, Is(Function::LangMatches)),
    new!("LANGDIR", 1, Is(Function::LangDir)),
    f("DATATYPE", 1, 1, Is(Function::Datatype)),
    f("IRI", 1, 1, Is(Function::Iri)),
    f("URI", 1, 1, Is(Function::Iri)),
    f("BNODE", 0, 1, Is(Function::BNode)),
    f("RAND", 0, 0, Is(Function::Rand)),
    f("ABS", 1, 1, Is(Function::Abs)),
    f("CEIL", 1, 1, Is(Function::Ceil)),
    f("FLOOR", 1, 1, Is(Function::Floor)),
    f("ROUND", 1, 1, Is(Function::Round)),
    f("CONCAT", 0, usize::MAX, Is(Function::Concat)),
    f("SUBSTR", 2, 3, Is(Function::SubStr)),
    f("STRLEN", 1, 1, Is(Function::StrLen)),
    f("REPLACE", 3, 4, Is(Function::Replace)),
    f("UCASE", 1, 1, Is(Function::UCase)),
    f("LCASE", 1, 1, Is(Function::LCase)),
    f("ENCODE_FOR_URI", 1, 1, Is(Function::EncodeForUri)),
    f("CONTAINS", 2, 2, Is(Function::Contains)),
    f("STRSTARTS", 2, 2, Is(Function::StrStarts)),
    f("STRENDS", 2, 2, Is(Function::StrEnds)),
    f("STRBEFORE", 2, 2, Is(Function::StrBefore)),
    f("STRAFTER", 2, 2, Is(Function::StrAfter)),
    f("YEAR", 1, 1, Is(Function::Year)),
    f("MONTH", 1, 1, Is(Function::Month)),
    f("DAY", 1, 1, Is(Function::Day)),
    f("HOURS", 1, 1, Is(Function::Hours)),
    f("MINUTES", 1, 1, Is(Function::Minutes)),
    f("SECONDS", 1, 1, Is(Function::Seconds)),
    f("TIMEZONE", 1, 1, Is(Function::Timezone)),
    f("TZ", 1, 1, Is(Function::Tz)),
    f("NOW", 0, 0, Is(Function::Now)),
    f("UUID", 0, 0, Is(Function::Uuid)),
    f("STRUUID", 0, 0, Is(Function::StrUuid)),
    f("MD5", 1, 1, Is(Function::Md5)),
    f("SHA1", 1, 1, Is(Function::Sha1)),
    f("SHA256", 1, 1, Is(Function::Sha256)),
    f("SHA384", 1, 1, Is(Function::Sha384)),
    f("SHA512", 1, 1, Is(Function::Sha512)),
    f("COALESCE", 0, usize::MAX, Coalesce),
    f("IF", 3, 3, If),
    f("STRLANG", 2, 2, Is(Function::StrLang)),
    new!("STRLANGDIR", 3, Is(Function::StrLangDir)),
    f("STRDT", 2, 2, Is(Function::StrDt)),
    f("sameTerm", 2, 2, SameTerm),
    f("isIRI", 1, 1, Is(Function::IsIri)),
    f("isURI", 1, 1, Is(Function::IsIri)),
    f("isBLANK", 1, 1, Is(Function::IsBlank)),
    f("isLITERAL", 1, 1, Is(Function::IsLiteral)),
    f("isNUMERIC", 1, 1, Is(Function::IsNumeric)),
    f("REGEX", 2, 3, Is(Function::Regex)),
    new!("hasLang", 1, Is(Function::HasLang)),
    new!("hasLangDir", 1, Is(Function::HasLangDir)),
    new!("TRIPLE", 3, Is(Function::Triple)),
    new!("SUBJECT", 1, Is(Function::Subject)),
    new!("PREDICATE", 1, Is(Function::Predicate)),
    new!("OBJECT", 1, Is(Function::Object)),
    new!("isTriple", 1, Is(Function::IsTriple)),
    // An extension, not in SPARQL (§10). `Function` keeps the variants of the upstream crate,
    // so a reserved name stands for it, which the sparq engine knows.
    new!("MULTIPLICITY", 0, Build::Multiplicity),
    with!(
        "sep-0002",
        "ADJUST",
        2,
        Is(Function::Adjust),
        "SPARQL-dev SEP 0002"
    ),
];

impl BuiltIn {
    pub(crate) fn named(name: &str) -> Option<&'static Self> {
        BUILT_IN.iter().find(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// The call with `args`, or what the parser expected instead.
    pub(crate) fn call(&self, args: Vec<Expression>) -> Result<Expression, &'static str> {
        const COUNT: &str = "another number of arguments";
        if args.len() < self.least || args.len() > self.most {
            return Err(COUNT);
        }
        Ok(match &self.build {
            Is(function) => Expression::FunctionCall(function.clone(), args),
            Coalesce => Expression::Coalesce(args),
            If => {
                let [a, b, c] = <[_; 3]>::try_from(args).map_err(|_| COUNT)?;
                Expression::If(Box::new(a), Box::new(b), Box::new(c))
            }
            SameTerm => {
                let [a, b] = <[_; 2]>::try_from(args).map_err(|_| COUNT)?;
                Expression::SameTerm(Box::new(a), Box::new(b))
            }
            #[cfg(feature = "sparql-12")]
            Build::Multiplicity => {
                let name = NamedNode::new_unchecked("urn:sparq:fn:multiplicity");
                Expression::FunctionCall(Function::Custom(name), args)
            }
            #[cfg(not(all(feature = "sparql-12", feature = "sep-0002")))]
            Build::Missing(message) => return Err(message),
        })
    }
}
