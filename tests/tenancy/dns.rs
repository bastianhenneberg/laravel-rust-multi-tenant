//! A small name server for the tests: it answers TXT questions from a table the tests fill, so a check goes the whole
//! way through the resolver, without the network.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Mutex, Once, OnceLock};

use hickory_resolver::proto::op::{Message, MessageType, OpCode, ResponseCode};
use hickory_resolver::proto::rr::rdata::{CNAME, TXT};
use hickory_resolver::proto::rr::{Name, RData, Record, RecordType};

/// What the server answers for a name.
#[derive(Debug, Clone)]
enum Answer {
    /// These TXT records, each in pieces as DNS splits long ones.
    Txt(Vec<Vec<String>>),
    /// A TXT record of `owner`, another name than the one asked for, after a CNAME to it when `through`.
    Elsewhere {
        owner: String,
        value: String,
        through: bool,
    },
    /// `SERVFAIL`, as a name server that is down answers.
    Fail,
}

/// The tests' name server, one for the whole test program; each test uses names of its own.
#[derive(Debug)]
pub struct Dns {
    socket: UdpSocket,
    answers: Mutex<HashMap<String, Answer>>,
}

/// The tests' name server, started on first use.
pub fn dns() -> &'static Dns {
    static DNS: OnceLock<Dns> = OnceLock::new();
    static SERVING: Once = Once::new();
    let dns = DNS.get_or_init(|| Dns {
        socket: UdpSocket::bind("127.0.0.1:0").unwrap(),
        answers: Mutex::new(HashMap::new()),
    });
    SERVING.call_once(|| {
        std::thread::spawn(|| serve(dns));
    });
    dns
}

impl Dns {
    /// Where it listens.
    pub fn address(&self) -> SocketAddr {
        self.socket.local_addr().unwrap()
    }

    /// Answers `name` with a TXT record of `value`.
    pub fn show(&self, name: &str, value: &str) {
        self.set(name, Answer::Txt(vec![vec![value.to_owned()]]));
    }

    /// Answers `name` with these TXT records, each in pieces.
    pub fn show_pieces(&self, name: &str, records: &[&[&str]]) {
        let records = records
            .iter()
            .map(|pieces| pieces.iter().map(|&piece| piece.to_owned()).collect())
            .collect();
        self.set(name, Answer::Txt(records));
    }

    /// Answers `name` with a CNAME to `target` and the TXT record of `target`, as a domain whose proof another zone
    /// keeps.
    pub fn show_through(&self, name: &str, target: &str, value: &str) {
        self.set(
            name,
            Answer::Elsewhere {
                owner: target.to_owned(),
                value: value.to_owned(),
                through: true,
            },
        );
    }

    /// Answers `name` with a TXT record of its own that shows something else, one of `owner` that shows `value`, and a
    /// CNAME of a third name to `owner`: a server's answer may carry records of other names, and those prove nothing.
    pub fn show_under(&self, name: &str, owner: &str, value: &str) {
        self.set(
            name,
            Answer::Elsewhere {
                owner: owner.to_owned(),
                value: value.to_owned(),
                through: false,
            },
        );
    }

    /// Answers `name` with `NXDOMAIN`, as for a record that was deleted.
    pub fn hide(&self, name: &str) {
        self.answers.lock().unwrap().remove(&key(name));
    }

    /// Answers `name` with `SERVFAIL`.
    pub fn fail(&self, name: &str) {
        self.set(name, Answer::Fail);
    }

    fn set(&self, name: &str, answer: Answer) {
        self.answers.lock().unwrap().insert(key(name), answer);
    }

    fn answer(&self, name: &str) -> Option<Answer> {
        self.answers.lock().unwrap().get(&key(name)).cloned()
    }
}

fn key(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn serve(dns: &Dns) {
    let mut buffer = [0; 4096];
    loop {
        let Ok((length, from)) = dns.socket.recv_from(&mut buffer) else {
            continue;
        };
        let Ok(question) = Message::from_vec(&buffer[..length]) else {
            continue;
        };
        let reply = reply(&question, dns);
        let _ = dns.socket.send_to(&reply.to_vec().unwrap(), from);
    }
}

fn reply(question: &Message, dns: &Dns) -> Message {
    let mut reply = Message::new(question.metadata.id, MessageType::Response, OpCode::Query);
    reply.metadata.recursion_desired = question.metadata.recursion_desired;
    reply.metadata.recursion_available = true;
    reply.queries.clone_from(&question.queries);
    let Some(query) = question.queries.first() else {
        reply.metadata.response_code = ResponseCode::FormErr;
        return reply;
    };
    let name = query.name();
    match dns.answer(&name.to_ascii()) {
        Some(Answer::Fail) => reply.metadata.response_code = ResponseCode::ServFail,
        Some(Answer::Txt(records)) if query.query_type() == RecordType::TXT => {
            for pieces in records {
                reply.answers.push(Record::from_rdata(
                    name.clone(),
                    60,
                    RData::TXT(TXT::try_new(pieces.into_iter().map(String::into_bytes)).unwrap()),
                ));
            }
        }
        Some(Answer::Elsewhere { owner, value, through }) if query.query_type() == RecordType::TXT => {
            let owner = Name::from_ascii(format!("{owner}.")).unwrap();
            if through {
                reply
                    .answers
                    .push(Record::from_rdata(name.clone(), 60, RData::CNAME(CNAME(owner.clone()))));
            } else {
                reply.answers.push(Record::from_rdata(
                    name.clone(),
                    60,
                    RData::TXT(TXT::try_new([b"something-else".to_vec()].into_iter()).unwrap()),
                ));
                // An alias of a third name leads to `owner`, which leads nowhere from the name asked.
                reply.answers.push(Record::from_rdata(
                    Name::from_ascii("third.alias.example.").unwrap(),
                    60,
                    RData::CNAME(CNAME(owner.clone())),
                ));
            }
            reply.answers.push(Record::from_rdata(
                owner,
                60,
                RData::TXT(TXT::try_new([value.into_bytes()].into_iter()).unwrap()),
            ));
        }
        Some(Answer::Txt(_) | Answer::Elsewhere { .. }) => {}
        None => reply.metadata.response_code = ResponseCode::NXDomain,
    }
    reply
}
