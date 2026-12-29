//! A private loopback RESP server. Each application opens its own real replay
//! pool and runs the production commands against a shared set of marks.
//! No proof reaches its expiry during these tests.

use sparq_lws_core::redis_replay::{BackendReplay, RedisReplayStore};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Default)]
struct Data {
    entries: HashMap<String, String>,
    offline: bool,
}

pub(super) struct Database {
    url: String,
    data: Arc<Mutex<Data>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<std::thread::JoinHandle<()>>,
}

impl Database {
    pub(super) fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        let data = Arc::new(Mutex::new(Data::default()));
        let (stop, mut done) = tokio::sync::oneshot::channel();
        let state = data.clone();
        // ReplayStore is synchronous. The Redis peer must make progress even
        // when all application threads are waiting for the same atomic SET.
        let task = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let server = tokio::net::TcpListener::from_std(listener).unwrap();
                    loop {
                        let socket = tokio::select! {
                            _ = &mut done => break,
                            accepted = server.accept() => accepted.unwrap().0,
                        };
                        tokio::spawn(serve(socket, state.clone()));
                    }
                });
        });
        Self {
            url,
            data,
            stop: Some(stop),
            task: Some(task),
        }
    }

    pub(super) fn connect(&self) -> BackendReplay {
        BackendReplay::Redis(
            RedisReplayStore::connect_with_timeout(&self.url, Duration::from_secs(2)).unwrap(),
        )
    }

    pub(super) fn offline(&self, offline: bool) {
        self.data.lock().unwrap().offline = offline;
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        drop(self.stop.take());
        self.task.take().unwrap().join().unwrap();
    }
}

async fn serve(socket: tokio::net::TcpStream, data: Arc<Mutex<Data>>) -> io::Result<()> {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let n = line
            .trim()
            .strip_prefix('*')
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!((1..=8).contains(&n));
        let mut args = Vec::new();
        for _ in 0..n {
            line.clear();
            reader.read_line(&mut line).await?;
            let size = line
                .trim()
                .strip_prefix('$')
                .unwrap()
                .parse::<usize>()
                .unwrap();
            assert!(size < 4096);
            let mut bytes = vec![0; size + 2];
            reader.read_exact(&mut bytes).await?;
            bytes.truncate(size);
            args.push(String::from_utf8(bytes).unwrap());
        }
        let reply = data.lock().unwrap().command(&args);
        reader.get_mut().write_all(reply.as_bytes()).await?;
    }
}

impl Data {
    fn command(&mut self, args: &[String]) -> String {
        match args[0].as_str() {
            "PING" => "+PONG\r\n".into(),
            "CLIENT" => "+OK\r\n".into(),
            _ if self.offline => "-ERR unavailable\r\n".into(),
            "GET" => match self.entries.get(&args[1]) {
                None => "$-1\r\n".into(),
                Some(value) => format!("${}\r\n{value}\r\n", value.len()),
            },
            "EXISTS" => format!(":{}\r\n", u8::from(self.entries.contains_key(&args[1]))),
            "SET" if args[3] == "NX" => {
                if args[1].starts_with("dpop:jti:") {
                    assert_eq!(args[4], "PX");
                    assert!(args[5].parse::<u64>().unwrap() > 0);
                }
                if self.entries.contains_key(&args[1]) {
                    return "$-1\r\n".into();
                }
                self.entries.insert(args[1].clone(), args[2].clone());
                "+OK\r\n".into()
            }
            _ => "-ERR unexpected command\r\n".into(),
        }
    }
}
