//! `nvim --embed` process and its msgpack-rpc connection.
use crate::ui::{Decoder, Op};
use anyhow::{Context, Result};
use rmp::decode::{read_array_len, read_int};
use rmpv::{Value, decode::read_value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{Sender, channel},
    thread,
};

pub enum NvimEvent {
    Redraw(Vec<Op>),
    /// Notification sent by `hooks.lua`.
    Dopa(Vec<Value>),
    Exited,
}

/// Whether nvim considers the screen complete after this batch.
pub fn has_flush(batch: &[Op]) -> bool {
    batch
        .iter()
        .any(|op| matches!(op, Op::Event { name, .. } if name == "flush"))
}

enum Message {
    Event(NvimEvent),
    /// Carries the id to answer to.
    Request(Value),
    Ignored,
}

fn read_message(r: &mut impl Read, decoder: &mut Decoder) -> Result<Message> {
    let n = read_array_len(r)?;
    let kind: u64 = read_int(r)?;
    if (kind, n) == (2, 3) {
        return Ok(match decoder.string(r)? {
            "redraw" => Message::Event(NvimEvent::Redraw(decoder.redraw(r)?)),
            "dopa" => match read_value(r)? {
                Value::Array(args) => Message::Event(NvimEvent::Dopa(args)),
                _ => Message::Ignored,
            },
            _ => {
                read_value(r)?;
                Message::Ignored
            }
        });
    }
    let mut rest = (1..n)
        .map(|_| read_value(r))
        .collect::<Result<Vec<_>, _>>()?;
    match (kind, rest.len()) {
        (0, 3) => return Ok(Message::Request(rest.swap_remove(0))),
        (1, 3) if !rest[1].is_nil() => eprintln!("nvim error: {}", rest[1]),
        _ => {}
    }
    Ok(Message::Ignored)
}

pub struct Nvim {
    tx: Sender<Value>,
    next_id: u64,
    child: Child,
}

impl Nvim {
    pub fn spawn(
        bin: &str,
        args: &[String],
        on_event: impl Fn(NvimEvent) + Send + 'static,
    ) -> Result<Self> {
        let mut child = Command::new(bin)
            .arg("--embed")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to start `{bin}`"))?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::with_capacity(1 << 16, child.stdout.take().unwrap());
        let (tx, rx) = channel::<Value>();

        // A dedicated writer keeps the UI thread from blocking on a full pipe.
        thread::spawn(move || {
            for msg in rx {
                if rmpv::encode::write_value(&mut stdin, &msg).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });

        let reply = tx.clone();
        thread::spawn(move || {
            let mut decoder = Decoder::new();
            loop {
                match read_message(&mut stdout, &mut decoder) {
                    Ok(Message::Event(e)) => on_event(e),
                    Ok(Message::Request(id)) => {
                        // Nothing here serves requests, but an unanswered one would hang nvim.
                        let error = "dopavim: method not supported".into();
                        let _ = reply.send(Value::Array(vec![1.into(), id, error, Value::Nil]));
                    }
                    Ok(Message::Ignored) => {}
                    Err(e) => {
                        // The pipe closes when nvim quits. Anything else deserves a word.
                        if !stdout.fill_buf().is_ok_and(|b| b.is_empty()) {
                            eprintln!("lost the connection to nvim: {e:#}");
                        }
                        break;
                    }
                }
            }
            on_event(NvimEvent::Exited);
        });
        Ok(Self {
            tx,
            next_id: 0,
            child,
        })
    }

    pub fn call(&mut self, method: &str, args: Vec<Value>) {
        self.next_id += 1;
        let _ = self.tx.send(Value::Array(vec![
            0.into(),
            self.next_id.into(),
            method.into(),
            Value::Array(args),
        ]));
    }

    pub fn attach(&mut self, cols: usize, rows: usize) {
        // Hooks go first: nvim runs the user's config only once a UI attaches.
        self.call(
            "nvim_exec_lua",
            vec![include_str!("hooks.lua").into(), Value::Array(vec![])],
        );
        let opts = [("rgb", true), ("ext_linegrid", true)]
            .map(|(k, v)| (Value::from(k), Value::from(v)))
            .to_vec();
        self.call(
            "nvim_ui_attach",
            vec![cols.into(), rows.into(), Value::Map(opts)],
        );
    }

    pub fn input(&mut self, keys: &str) {
        self.call("nvim_input", vec![keys.into()]);
    }

    pub fn exit_code(&mut self) -> i32 {
        self.child.wait().ok().and_then(|s| s.code()).unwrap_or(0)
    }
}
