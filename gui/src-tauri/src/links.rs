// Open one of the app's own GitHub pages in the system browser (the "Report a problem" dialog).
//
// A `target="_blank"` link does nothing in this shell on Linux and macOS, where the webview has
// no new-window handler. An opener plugin would let any script in the webview open any address,
// so this command accepts only the project's new-issue form and its security policy. The shell
// itself sends no request: the operating system hands the link to the user's browser.

use std::process::{Command, Stdio};

/// Keep in step with gui/app/src/lib/problem-report.ts.
const ISSUE_FORM: &str = "https://github.com/sparq-org/sparq/issues/new?";
const SECURITY_POLICY: &str = "https://github.com/sparq-org/sparq/blob/main/SECURITY.md";
const MAX_URL_LENGTH: usize = 8192;

/// Whether `url` is one of the two destinations. The query may hold only what the browser's
/// `URLSearchParams` emits, so no quote, space or control character reaches the opener.
fn is_project_page(url: &str) -> bool {
    url == SECURITY_POLICY
        || (url.len() <= MAX_URL_LENGTH
            && url.strip_prefix(ISSUE_FORM).is_some_and(|query| {
                query
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"*-._+%&=".contains(&b))
            }))
}

/// The platform's own "open this" program, called directly: no shell reads the URL.
fn opener() -> Command {
    if cfg!(target_os = "windows") {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let mut command = Command::new(format!(r"{root}\System32\rundll32.exe"));
        command.arg("url.dll,FileProtocolHandler");
        command
    } else if cfg!(target_os = "macos") {
        Command::new("/usr/bin/open")
    } else {
        Command::new("xdg-open")
    }
}

/// Ask the system browser to open `url`. `Ok` means the request was handed over, not that a page
/// appeared: the openers do not report that reliably, and the dialog words it accordingly.
#[tauri::command]
pub fn open_project_page(url: String) -> Result<(), String> {
    if !is_project_page(&url) {
        return Err("The app only opens its own GitHub pages.".to_string());
    }
    let mut child = opener()
        .arg(&url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("No browser could be started: {e}"))?;
    // `xdg-open` may live as long as the browser it started: reap it off the main thread.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_issue_form_and_the_security_policy_open() {
        assert!(is_project_page(SECURITY_POLICY));
        assert!(is_project_page(&format!(
            "{ISSUE_FORM}template=bug.yml&logs=App+version%3A+0.1.9%0Ax*y"
        )));

        for refused in [
            "",
            "https://example.org/",
            "file:///etc/passwd",
            "https://github.com/sparq-org/sparq/issues/new",
            "https://github.com.example.org/sparq-org/sparq/issues/new?a=b",
            "https://github.com/sparq-org/sparq/blob/main/SECURITY.md?x",
            &format!("{ISSUE_FORM}logs=a b"),
            &format!("{ISSUE_FORM}logs=\" --flag"),
            &format!("{ISSUE_FORM}logs=a\nb"),
            &format!("{ISSUE_FORM}#fragment"),
            &format!("{ISSUE_FORM}logs={}", "a".repeat(MAX_URL_LENGTH)),
        ] {
            assert!(!is_project_page(refused), "{refused:?}");
        }
    }

    #[test]
    fn a_refused_address_starts_nothing() {
        assert!(open_project_page("https://example.org/".into()).is_err());
    }
}
