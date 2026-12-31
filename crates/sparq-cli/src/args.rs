//! The command line is checked before any work starts: what a command does not know ends it with
//! exit code 2, so that a misspelled option is not silently left out.

/// Prints `message` and the usage line of the command, and exits 2.
pub(crate) fn refuse(message: &str, usage: &str) -> ! {
    eprintln!("{message}\nusage: {usage}");
    std::process::exit(2);
}

/// Check the positional count after removing any named options.
pub(crate) fn at_most(args: &[String], most: usize, usage: &str) {
    if let Some(extra) = args.get(2 + most) {
        refuse(&format!("unexpected argument '{extra}'"), usage);
    }
}

/// The positional arguments after the name of the command, at most `most`. `flags` names each
/// option and says whether a value follows it.
pub(crate) fn positional<'a>(
    args: &'a [String],
    flags: &[(&str, bool)],
    most: usize,
    usage: &str,
) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut rest = args.iter().skip(2);
    while let Some(arg) = rest.next() {
        match flags.iter().find(|(name, _)| name == arg) {
            Some((_, true)) => drop(rest.next()),
            Some(_) => {}
            None if arg.starts_with("--") => refuse(&format!("unknown flag {arg}"), usage),
            None if found.len() == most => refuse(&format!("unexpected argument '{arg}'"), usage),
            None => found.push(arg.as_str()),
        }
    }
    found
}

/// An optional number, which must be at least 1.
pub(crate) fn number(arg: Option<&String>, default: usize, what: &str, usage: &str) -> usize {
    match arg.map(|arg| (arg, arg.parse())) {
        None => default,
        Some((_, Ok(n))) if n > 0 => n,
        Some((arg, _)) => refuse(
            &format!("{what} must be a positive number, not '{arg}'"),
            usage,
        ),
    }
}

/// An optional word that switches something on.
pub(crate) fn switch(arg: Option<&String>, word: &str, usage: &str) -> bool {
    match arg {
        None => false,
        Some(arg) if arg == word => true,
        Some(arg) => refuse(&format!("unexpected argument '{arg}'"), usage),
    }
}
