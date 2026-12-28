//! Bounded index lock wait shared by native boot and the in-process handover drill.

use std::io;
use std::time::Duration;

pub(crate) fn open_with_retry<T>(
    dir: &std::path::Path,
    wait: Duration,
    mut open: impl FnMut(&std::path::Path) -> io::Result<T>,
) -> io::Result<T> {
    let started = std::time::Instant::now();
    const INITIAL_BACKOFF: Duration = Duration::from_millis(10);
    let mut backoff = INITIAL_BACKOFF;
    loop {
        match open(dir) {
            Ok(value) => return Ok(value),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let remaining = wait.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!(
                            "cannot acquire data-directory index lock {} (inside {}/sparq.lock): {error}",
                            dir.with_extension("lock").display(),
                            dir.display()
                        ),
                    ));
                }
                if backoff == INITIAL_BACKOFF {
                    eprintln!(
                        "  STORAGE: waiting for index lock {}",
                        dir.with_extension("lock").display()
                    );
                }
                std::thread::sleep(backoff.min(remaining));
                backoff = (backoff * 2).min(Duration::from_millis(250));
            }
            Err(error) => return Err(error),
        }
    }
}
