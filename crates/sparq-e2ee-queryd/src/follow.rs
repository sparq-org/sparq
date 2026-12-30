//! Keeps the replica up to date and hands it to the endpoint.

use crate::Endpoint;
use sparq_e2ee_ng::broker_protocol::{BrokerTransport, StreamTransport};
use sparq_e2ee_sync::{
    Client, Connection, ConnectionLimits, Error, FileStore, Invitation, Settings,
};
use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt::Display;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// How long to wait for the broker before a request is sent again.
const PATIENCE: Duration = Duration::from_secs(10);
/// The pause before the next try, which doubles up to the second one.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// How often a connection may bring a sync that does not end.
const TRIES: u32 = 5;
/// No invitation is larger.
const MAX_INVITATION: u64 = 1 << 20;

/// The invitations of this server, as files in one directory.
struct Invitations {
    dir: PathBuf,
    /// The files that were looked at, and what they looked like then.
    seen: HashMap<PathBuf, (u64, SystemTime)>,
}

impl Invitations {
    /// What is new since the last call, by file. Files whose name starts with a dot are
    /// skipped, so that one can be written under such a name and then renamed.
    fn new_files(&mut self) -> io::Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            // Follows links, as mounted secrets are.
            let about = match std::fs::metadata(&path) {
                Ok(about) => about,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if !about.is_file() || entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let looks = (about.len(), about.modified()?);
            if self.seen.insert(path.clone(), looks) != Some(looks) {
                found.push(path);
            }
        }
        found.sort();
        Ok(found)
    }
}

/// The invitation in a file. This server must not be able to write.
fn read(path: &Path) -> Result<Invitation, String> {
    let read = || -> io::Result<Zeroizing<Vec<u8>>> {
        let file = std::fs::File::open(path)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(file.metadata()?.len() as usize + 1));
        file.take(MAX_INVITATION).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let invitation = read()
        .map_err(|e| e.to_string())
        .and_then(|bytes| Invitation::decode(&bytes).map_err(|e| e.to_string()))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let more_than_reads = |access: &sparq_e2ee_sync::Access| {
        let capability = &access.capability;
        capability.publisher_key().is_some() || capability.admin_key().is_some()
    };
    if invitation.access.iter().any(more_than_reads) {
        return Err(format!(
            "{}: this invitation is for a writer or an administrator. A server that answers \
             queries only needs to read: invite it with `BranchKeys::reader`",
            path.display()
        ));
    }
    Ok(invitation)
}

/// Follows one branch as a reader and [publishes](Endpoint::publish) what it has.
pub struct Follower {
    client: Client<FileStore>,
    endpoint: Endpoint,
    invitations: Invitations,
    synced: Option<u64>,
}

impl Follower {
    /// Open the replica in the directory `store` with the invitations in the directory
    /// `invitations`: one file with the bytes of `Invitation::encode` for each.
    pub fn open(invitations: &Path, store: &Path, endpoint: Endpoint) -> Result<Self, String> {
        let mut dir = Invitations {
            dir: invitations.to_owned(),
            seen: HashMap::new(),
        };
        let in_dir = |e: &dyn Display| format!("{}: {e}", invitations.display());
        let files = dir.new_files().map_err(|e| in_dir(&e))?;
        let all: Vec<_> = files
            .iter()
            .map(|path| read(path))
            .collect::<Result<_, _>>()?;
        let mine = Invitation::join(all).map_err(|e| in_dir(&e))?;
        let client = FileStore::open(store)
            .map_err(Error::StoreIo)
            .and_then(|store| Client::open(store, mine.branch, &mine.access, Settings::default()))
            .map_err(|e| format!("{}: {e}", store.display()))?;
        Ok(Follower {
            client,
            endpoint,
            invitations: dir,
            synced: None,
        })
    }

    /// Take in new invitations. One that is no good is reported and left out.
    fn take_invitations(&mut self) -> Result<(), Error> {
        let files = match self.invitations.new_files() {
            Ok(files) => files,
            Err(e) => {
                log(format_args!("{}: {e}", self.invitations.dir.display()));
                return Ok(());
            }
        };
        for path in files {
            let invitation = match read(&path) {
                Ok(invitation) => invitation,
                Err(why) => {
                    log(why);
                    continue;
                }
            };
            for access in &invitation.access {
                match self.client.import(access) {
                    Err(e) if is_final(&e) => return Err(e),
                    Err(e) => log(format_args!("{}: {e}", path.display())),
                    Ok(()) => {}
                }
            }
        }
        Ok(())
    }

    /// Sync once, with new invitations if there are any, and answer from the result.
    /// Returns whether everything was fetched. `now` is the unix time in seconds.
    pub fn step<T: BrokerTransport>(
        &mut self,
        connection: &mut Connection<T>,
        now: u64,
    ) -> Result<bool, Error> {
        self.take_invitations()?;
        let complete = self.client.sync(connection, now)?.complete;
        if complete {
            self.synced = Some(now);
        }
        self.endpoint.publish(&self.client, self.synced);
        Ok(complete)
    }

    /// Follow the branch at the TCP address `broker`, and sync at least once in `interval`.
    /// Returns only if the replica cannot go on; whatever the broker does is tried again.
    pub fn run(mut self, broker: &str, interval: Duration) -> Result<Infallible, Error> {
        let mut pause = PAUSE;
        loop {
            let before = self.synced;
            match self.follow(broker, interval) {
                Err(e) if is_final(&e) => return Err(e),
                Err(e) => log(e),
                Ok(()) => log("the broker does not have everything that it announced"),
            }
            if self.synced != before {
                pause = PAUSE;
            }
            thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    /// Use one connection as long as it is of use.
    fn follow(&mut self, broker: &str, interval: Duration) -> Result<(), Error> {
        let limits = ConnectionLimits::default();
        let link = StreamTransport::new(
            connect(broker).map_err(Error::Transport)?,
            limits.max_frame_bytes,
        )
        .with_max_wait(PATIENCE);
        let mut connection = Connection::open(link, limits)?;
        let mut tries = 0;
        while tries < TRIES {
            let started = Instant::now();
            if self.step(&mut connection, unix_time())? {
                tries = 0;
                // Until there is news, or the next sync is due.
                loop {
                    let left = interval.saturating_sub(started.elapsed());
                    if left.is_zero() {
                        break;
                    }
                    set_patience(&connection, left.min(PATIENCE))?;
                    if connection.wait()? {
                        break;
                    }
                }
                set_patience(&connection, PATIENCE)?;
            } else {
                tries += 1;
                thread::sleep(PAUSE);
            }
        }
        Ok(())
    }
}

/// Whether trying again changes nothing.
fn is_final(error: &Error) -> bool {
    !matches!(
        error,
        Error::Transport(_) | Error::Refused(_) | Error::Protocol(_) | Error::Paused
    )
}

fn set_patience(
    connection: &Connection<StreamTransport<TcpStream>>,
    patience: Duration,
) -> Result<(), Error> {
    let stream = connection.transport().get_ref();
    let set = stream.set_read_timeout(Some(patience));
    set.map_err(Error::Transport)
}

fn connect(broker: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::new(ErrorKind::NotFound, "no address");
    for addr in broker.to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, PATIENCE) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                stream.set_read_timeout(Some(PATIENCE))?;
                stream.set_write_timeout(Some(PATIENCE))?;
                return Ok(stream);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn unix_time() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

/// A closed stderr must not stop the server, so no `eprintln!`.
pub(crate) fn log(message: impl Display) {
    let _ = writeln!(io::stderr(), "sparq-e2ee-queryd: {message}");
}
