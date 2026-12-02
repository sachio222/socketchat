//! The lines `socketchat pipe` reads and writes: one JSON object per line.
//! Commands come in on stdin, events go out on stdout.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A command's `id`: a string or a number, echoed on its answer as it came.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Id {
    Text(String),
    Number(serde_json::Number),
}

impl Id {
    /// The id a command line carries, when it is a string or a number.
    fn of(v: &serde_json::Value) -> Option<Id> {
        match v {
            serde_json::Value::String(s) => Some(Id::Text(s.clone())),
            serde_json::Value::Number(n) => Some(Id::Number(n.clone())),
            _ => None,
        }
    }
}

impl From<&str> for Id {
    fn from(s: &str) -> Id {
        Id::Text(s.into())
    }
}

/// A command read from stdin. Each may carry an `id`, which the answer echoes.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    /// Send a text message to a room.
    Send {
        id: Option<Id>,
        group: String,
        text: String,
    },
    /// Send a file to a room.
    SendFile {
        id: Option<Id>,
        group: String,
        path: PathBuf,
    },
    /// Save a file a room member sent, as a copy in `dir`.
    Save {
        id: Option<Id>,
        group: String,
        /// The file id from the `file` event, as lowercase hex.
        file: String,
        dir: PathBuf,
    },
    /// Make an invite link for a room.
    Invite { id: Option<Id>, group: String },
    /// Report a room's members and encryption.
    Status { id: Option<Id>, group: String },
    /// Remove a member from a room.
    Remove {
        id: Option<Id>,
        group: String,
        member: String,
    },
    /// End the process with exit code 0.
    Quit,
}

/// The `op` names `parse` accepts.
const OPS: [&str; 7] = [
    "send",
    "send_file",
    "save",
    "invite",
    "status",
    "remove",
    "quit",
];

/// Why a command failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    /// The line was not a JSON object.
    BadJson,
    /// The `op` is not one this program knows.
    UnknownOp,
    /// A field the `op` needs was left out.
    MissingField,
    /// No room has that name.
    NoSuchGroup,
    /// No member of the room has that name.
    NoSuchMember,
    /// No file has that id.
    NoSuchFile,
    /// The file is over the size limit.
    FileTooLarge,
    /// The room does not let you do that.
    NotAllowed,
    /// A post went out and its answer never came, so the room may or may
    /// not hold the text.
    OutcomeUnknown,
    /// Anything else.
    Failed,
}

/// One member in a `status` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemberStatus {
    pub name: String,
    pub verified: bool,
    pub admin: bool,
    pub you: bool,
}

/// An event written to stdout. Events that answer a command echo its `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Out {
    /// First line, once the profile is open.
    Ready { name: String, version: String },
    /// A text message went out.
    Sent {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        seq: u64,
    },
    /// The room's posting limit holds a text back for about `wait_secs`.
    /// Its answer, `sent` or an `error`, comes when it goes or fails; until
    /// then later commands wait their turn.
    Held {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        wait_secs: u64,
    },
    /// A file went out.
    SentFile {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        file: String,
        name: String,
        size: u64,
    },
    /// A file was saved.
    Saved {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        file: String,
        path: PathBuf,
    },
    /// An invite link was made.
    Invite {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        link: String,
    },
    /// A room's members and encryption.
    Status {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        suite: String,
        post_quantum: bool,
        members: Vec<MemberStatus>,
    },
    /// A member was removed.
    Removed {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        group: String,
        member: String,
    },
    /// Someone else's message or a room notice.
    Message {
        group: String,
        from: String,
        text: String,
        at: i64,
        seq: u64,
        notice: bool,
    },
    /// Someone offered a file.
    File {
        group: String,
        from: String,
        file: String,
        name: String,
        size: u64,
        mime: String,
    },
    /// A member appeared in a room.
    Joined {
        group: String,
        name: String,
        verified: bool,
    },
    /// A member left a room.
    Left { group: String, name: String },
    /// This profile is in a new room. `verified` is whether the invite
    /// that brought it in checked out and its inviter is confirmed; one
    /// that waits for its inviter gets `invite_confirmed` later.
    Room { group: String, verified: bool },
    /// A room has a new name, in `group`; `old` is the name it had.
    Renamed { group: String, old: String },
    /// A room's topic was set, or cleared when `text` is empty.
    Topic { group: String, text: String },
    /// An admin changed a room's settings. `slow_secs` is how long each
    /// member who is not an admin waits between posts (0 is off), and
    /// `invite` is who may invite: `admins` or `anyone`.
    Settings {
        group: String,
        slow_secs: u32,
        invite: String,
    },
    /// An admin voted on closing a room.
    CloseVote { group: String },
    /// The person who invited this profile into a room confirmed it, so
    /// the join now counts as verified.
    InviteConfirmed { group: String, name: String },
    /// Something the person should know about.
    Warning { text: String },
    /// The connection to a server dropped. `server` names it as the
    /// profile does: its host, with `:port` when the port is not the usual
    /// one.
    Disconnected {
        #[serde(skip_serializing_if = "Option::is_none")]
        server: Option<String>,
    },
    /// The connection to a server is back.
    Reconnected {
        #[serde(skip_serializing_if = "Option::is_none")]
        server: Option<String>,
    },
    /// A room this profile was in is gone.
    Closed { group: String },
    /// A command or the connection failed.
    Error {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        #[serde(skip_serializing_if = "Option::is_none")]
        op: Option<String>,
        code: ErrorCode,
        text: String,
    },
}

impl Out {
    /// An `error` event, echoing the command's `id` and `op` when it had them.
    pub fn error(
        id: Option<Id>,
        op: Option<&str>,
        code: ErrorCode,
        text: impl Into<String>,
    ) -> Out {
        Out::Error {
            id,
            op: op.map(str::to_owned),
            code,
            text: text.into(),
        }
    }
}

/// Read one command line. A line that cannot be a command gives the `error`
/// event to print in its place.
// The error is the event to print, so the caller prints it as it is.
#[allow(clippy::result_large_err)]
pub fn parse(line: &str) -> Result<Command, Out> {
    let value: serde_json::Value = serde_json::from_str(line).map_err(|e| {
        Out::error(
            None,
            None,
            ErrorCode::BadJson,
            format!("That line is not valid JSON: {e}."),
        )
    })?;
    let Some(object) = value.as_object() else {
        return Err(Out::error(
            None,
            None,
            ErrorCode::BadJson,
            "Each line must be a JSON object.",
        ));
    };
    let id = object.get("id").and_then(Id::of);
    let Some(op_value) = object.get("op") else {
        return Err(Out::error(
            id,
            None,
            ErrorCode::MissingField,
            "The command has no \"op\".",
        ));
    };
    let op = op_value.as_str().unwrap_or("").to_owned();
    if !OPS.contains(&op.as_str()) {
        return Err(Out::error(
            id,
            None,
            ErrorCode::UnknownOp,
            "That op is not one of send, send_file, save, invite, status, remove or quit.",
        ));
    }
    serde_json::from_value(value).map_err(|e| {
        Out::error(
            id,
            Some(&op),
            ErrorCode::MissingField,
            format!("The {op} command is missing a field or has one of the wrong kind: {e}."),
        )
    })
}

/// An event as one line of compact JSON, with its `\n`.
pub fn line(out: &Out) -> String {
    let mut text = serde_json::to_string(out).expect("events are plain data and always serialise");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `code` of an error event, as it appears on the wire.
    fn code(result: Result<Command, Out>) -> String {
        let out = result.expect_err("expected an error event");
        let value: serde_json::Value = serde_json::from_str(&line(&out)).unwrap();
        assert_eq!(value["ev"], "error");
        value["code"].as_str().unwrap().to_owned()
    }

    #[test]
    fn parses_send_with_id() {
        let c = parse(r#"{"op":"send","id":"7","group":"Ada and Bo","text":"hi"}"#).unwrap();
        assert_eq!(
            c,
            Command::Send {
                id: Some("7".into()),
                group: "Ada and Bo".into(),
                text: "hi".into()
            }
        );
    }

    #[test]
    fn a_number_id_is_echoed_as_a_number() {
        let c = parse(r#"{"op":"status","id":7,"group":"Demo"}"#).unwrap();
        let id = Some(Id::Number(7.into()));
        assert_eq!(
            c,
            Command::Status {
                id: id.clone(),
                group: "Demo".into()
            }
        );
        assert_eq!(
            line(&Out::Sent {
                id,
                group: "Demo".into(),
                seq: 3
            }),
            "{\"ev\":\"sent\",\"id\":7,\"group\":\"Demo\",\"seq\":3}\n"
        );
        let out = parse(r#"{"op":"dance","id":2.5}"#).unwrap_err();
        assert!(line(&out).contains("\"id\":2.5"), "{}", line(&out));
        // Any other kind of id is not one: the error cannot echo it.
        let out = parse(r#"{"op":"status","id":true,"group":"Demo"}"#).unwrap_err();
        let v: serde_json::Value = serde_json::from_str(&line(&out)).unwrap();
        assert_eq!(v["code"], "missing-field", "{v}");
        assert!(v.get("id").is_none(), "{v}");
    }

    #[test]
    fn bad_json_and_unknown_op_and_missing_field_are_error_events() {
        assert_eq!(code(parse("not json")), "bad-json");
        assert_eq!(code(parse(r#"{"op":"dance"}"#)), "unknown-op");
        assert_eq!(code(parse(r#"{"op":"send","group":"x"}"#)), "missing-field");
    }

    #[test]
    fn events_serialise_exactly() {
        assert_eq!(
            line(&Out::Ready {
                name: "Ada".into(),
                version: "0.7.0".into()
            }),
            "{\"ev\":\"ready\",\"name\":\"Ada\",\"version\":\"0.7.0\"}\n"
        );
        assert_eq!(
            line(&Out::Sent {
                id: None,
                group: "g".into(),
                seq: 4
            }),
            "{\"ev\":\"sent\",\"group\":\"g\",\"seq\":4}\n"
        );
    }

    #[test]
    fn error_event_echoes_id_and_op() {
        let e = Out::error(
            Some("9".into()),
            Some("save"),
            ErrorCode::NoSuchFile,
            "No file with that id.",
        );
        assert_eq!(
            line(&e),
            "{\"ev\":\"error\",\"id\":\"9\",\"op\":\"save\",\"code\":\"no-such-file\",\"text\":\"No file with that id.\"}\n"
        );
    }

    #[test]
    fn unknown_op_keeps_the_id() {
        let out = parse(r#"{"op":"dance","id":"3"}"#).unwrap_err();
        let value: serde_json::Value = serde_json::from_str(&line(&out)).unwrap();
        assert_eq!(value["code"], "unknown-op");
        assert_eq!(value["id"], "3");
    }

    #[test]
    fn a_line_that_is_not_an_object_is_bad_json() {
        assert_eq!(code(parse("[1]")), "bad-json");
    }

    #[test]
    fn status_and_message_events_use_the_documented_field_names() {
        assert_eq!(
            line(&Out::Status {
                id: Some("2".into()),
                group: "Demo".into(),
                suite: "MLS_128".into(),
                post_quantum: false,
                members: vec![MemberStatus {
                    name: "ada".into(),
                    verified: true,
                    admin: true,
                    you: true
                }],
            }),
            "{\"ev\":\"status\",\"id\":\"2\",\"group\":\"Demo\",\"suite\":\"MLS_128\",\"post_quantum\":false,\"members\":[{\"name\":\"ada\",\"verified\":true,\"admin\":true,\"you\":true}]}\n"
        );
        assert_eq!(
            line(&Out::Message {
                group: "Demo".into(),
                from: "bo".into(),
                text: "hi".into(),
                at: 1700000000,
                seq: 5,
                notice: false
            }),
            "{\"ev\":\"message\",\"group\":\"Demo\",\"from\":\"bo\",\"text\":\"hi\",\"at\":1700000000,\"seq\":5,\"notice\":false}\n"
        );
    }

    #[test]
    fn held_event_echoes_the_id_and_says_how_long() {
        assert_eq!(
            line(&Out::Held {
                id: Some("4".into()),
                group: "Demo".into(),
                wait_secs: 9
            }),
            "{\"ev\":\"held\",\"id\":\"4\",\"group\":\"Demo\",\"wait_secs\":9}\n"
        );
    }

    #[test]
    fn room_events_use_the_documented_field_names() {
        let cases = [
            (
                Out::Room {
                    group: "Book club".into(),
                    verified: false,
                },
                r#"{"ev":"room","group":"Book club","verified":false}"#,
            ),
            (
                Out::Renamed {
                    group: "Book club".into(),
                    old: "Books".into(),
                },
                r#"{"ev":"renamed","group":"Book club","old":"Books"}"#,
            ),
            (
                Out::Topic {
                    group: "Demo".into(),
                    text: "".into(),
                },
                r#"{"ev":"topic","group":"Demo","text":""}"#,
            ),
            (
                Out::Settings {
                    group: "Demo".into(),
                    slow_secs: 30,
                    invite: "admins".into(),
                },
                r#"{"ev":"settings","group":"Demo","slow_secs":30,"invite":"admins"}"#,
            ),
            (
                Out::CloseVote {
                    group: "Demo".into(),
                },
                r#"{"ev":"close_vote","group":"Demo"}"#,
            ),
            (
                Out::InviteConfirmed {
                    group: "Demo".into(),
                    name: "Ada".into(),
                },
                r#"{"ev":"invite_confirmed","group":"Demo","name":"Ada"}"#,
            ),
        ];
        for (out, want) in cases {
            assert_eq!(line(&out), format!("{want}\n"));
        }
    }

    #[test]
    fn connection_events_name_the_server() {
        assert_eq!(
            line(&Out::Disconnected {
                server: Some("chat.example.org".into())
            }),
            "{\"ev\":\"disconnected\",\"server\":\"chat.example.org\"}\n"
        );
        assert_eq!(
            line(&Out::Reconnected {
                server: Some("127.0.0.1:9000".into())
            }),
            "{\"ev\":\"reconnected\",\"server\":\"127.0.0.1:9000\"}\n"
        );
    }

    #[test]
    fn outcome_unknown_is_kebab_case() {
        let e = Out::error(None, Some("send"), ErrorCode::OutcomeUnknown, "x");
        assert!(
            line(&e).contains("\"code\":\"outcome-unknown\""),
            "{}",
            line(&e)
        );
    }
}
