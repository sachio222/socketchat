# socketchat pipe

`socketchat pipe` is for a program that wants to stay connected to Socketchat, such as a web page or an AI agent. It opens your profile once, stays connected, reads one JSON command per line on standard input and prints one JSON event per line on standard output. A message someone sends arrives on standard output at once, without the program asking.

This page lists every command, event and error code. The rules behind them, with how each failure is handled, are in [docs/contracts/pipe-mode.md](contracts/pipe-mode.md).

## Start it

```
SOCKETCHAT_PASSPHRASE='your passphrase' socketchat pipe
```

The passphrase comes from the `SOCKETCHAT_PASSPHRASE` environment variable, or from a prompt on the terminal when the variable is not set. It never comes from standard input, so a command line cannot carry it. `SOCKETCHAT_HOME` picks the profile folder, as for every other command.

The first line is a `ready` event naming the profile:

```
{"ev":"ready","name":"Ada","version":"0.7.0"}
```

A profile can be open in one place at a time. While the chat screen has it open, `pipe` cannot.

## Line rules

- Each line is one JSON object in UTF-8, ended by `\n`. A line may be up to 2 MiB.
- Blank lines are skipped.
- A line that is too long, is not valid UTF-8 or is not a JSON object is answered with an `error` event, code `bad-json`. The process keeps running.
- Any command may carry an `id`, a string or a number. The event that answers the command, and an `error` for it, repeats the `id` as it came.
- Commands are answered one at a time, in the order they arrive.
- A room is named by `group`, matched by name and ignoring case, as `socketchat send --group` does.
- Standard input ending, or a `quit` command, ends the process with exit code 0 once the command in progress has been answered.
- A profile that cannot be opened prints one `error` event, code `failed`, and no `ready`. The exit code is 2 when the passphrase does not open the profile, and 1 for anything else, such as a profile open elsewhere.

## Commands

| `op` | Fields | Answer |
|---|---|---|
| `send` | `group`, `text` | `sent` |
| `send_file` | `group`, `path` | `sent_file` |
| `save` | `group`, `file`, `dir` | `saved` |
| `invite` | `group` | `invite` |
| `status` | `group` | `status` |
| `remove` | `group`, `member` | `removed` |
| `quit` | none | the process exits 0 |

Every command except `quit` may also carry `id`.

- `file` in `save` is the id from a `file` or `sent_file` event: 32 lowercase hex digits.
- `dir` in `save` must be a folder that exists. The file is saved there under a new name if one with its name is there already, and never replaces a file.
- `path` in `send_file` is used as given. A photo Socketchat can clean keeps no location or device data, but a video, or a photo it cannot clean, goes out as it is, and `pipe` does not ask first.
- `member` in `remove` is a name. When two members share it, the error asks for the name with the start of the key, as `bo#1a2b`.
- A message that the room's posting limit holds back gets a `held` event at once, with the same `id` and `wait_secs`, about how long it waits. Its answer, `sent` or an `error`, comes when it goes or fails. A room's slow mode can make that wait up to six hours, and while a message is held, the commands after it wait their turn and are read only once it is answered. Closing standard input during a hold does not cancel it: `pipe` exits once the held message has gone or failed.

Example:

```
{"op":"send","id":"1","group":"Climbing Saturdays","text":"I will be 10 minutes late."}
{"ev":"sent","id":"1","group":"Climbing Saturdays","seq":42}
```

## Events

Events that answer a command repeat its `id` when it had one. Later versions may add events, and fields to events, so a program should skip any `ev` it does not know and ignore any field it does not know.

| `ev` | Fields | When |
|---|---|---|
| `ready` | `name`, `version` | First line, once the profile is open. |
| `sent` | `group`, `seq` | A text went out. `seq` is its place in the room. |
| `held` | `group`, `wait_secs` | The room's posting limit holds a `send` back for about `wait_secs` seconds. Its answer comes later. |
| `sent_file` | `group`, `file`, `name`, `size` | A file went out. `size` is in bytes. |
| `saved` | `group`, `file`, `path` | A file was saved at `path`. |
| `invite` | `group`, `link` | An invite link was made. Anyone who holds the link can join. |
| `status` | `group`, `suite`, `post_quantum`, `members` | A room's encryption and members. Each member has `name`, `verified`, `admin` and `you`. |
| `removed` | `group`, `member` | A member was removed. |
| `message` | `group`, `from`, `text`, `at`, `seq`, `notice` | Someone else's message. `at` is Unix seconds. `notice` is false: room notices do not print, and the changes they describe arrive as events of their own. |
| `file` | `group`, `from`, `file`, `name`, `size`, `mime` | Someone offered a file. Pass its `file` to `save`. `mime` is the sender's word for the kind of file. |
| `joined` | `group`, `name`, `verified` | A member appeared in a room. |
| `left` | `group`, `name` | A member left a room. |
| `room` | `group`, `verified` | This profile is in a new room, such as one it asked to join before `pipe` started. The name comes in a message of its own, so `pipe` holds the room's events until it arrives, for at most 2 seconds. A room whose name is later than that prints as `a chat`, and `renamed` follows with the name. `verified` is true when the invite checked out and its inviter confirmed it; when false, an `invite_confirmed` may follow. |
| `renamed` | `group`, `old` | A room has a new name, in `group`. `old` is the name it had. Every later event uses the new name. |
| `topic` | `group`, `text` | A room's topic was set, or cleared when `text` is empty. |
| `settings` | `group`, `slow_secs`, `invite` | An admin changed a room's settings. `slow_secs` is how long each member who is not an admin waits between messages, 0 when slow mode is off. `invite` is `admins` or `anyone`: who may make invite links. |
| `close_vote` | `group` | An admin voted on closing the room. If the room closes, `closed` follows. |
| `invite_confirmed` | `group`, `name` | `name`, who invited this profile into the room, confirmed it, so the join now counts as verified. |
| `warning` | `text` | Something you should know about, such as a failed write to your own log. |
| `disconnected` | `server` | The connection to a server dropped. `server` is its host, with `:port` when the port is not 7444. It prints once per outage of that server. |
| `reconnected` | `server` | The connection to that server is back. |
| `closed` | `group` | A room this profile was in is gone: it closed, or this profile was removed. Its messages are then deleted from this computer, as every other `socketchat` command deletes them. |
| `error` | `id`, `op`, `code`, `text` | A command or the connection failed. `id` and `op` are present when the command had them. |

When `pipe` starts, it first prints every message and file that reached the profile and has not been read, room by room and oldest first, including any the chat screen or `socketchat sync` fetched. Only then does it read commands. A `message` or `file` event prints once: after it prints, a restart does not print it again. Anything that happens in a room arrives at once by push, and a quiet connection checks in once a minute. While a server cannot be reached, `pipe` keeps reading commands, messages in rooms on your other servers keep arriving at once, and `pipe` tries that server again, also while a message is held: 1 second after it went down, then twice as long after each failed try, up to a minute, each wait a little longer or shorter at random. Each of those tries runs apart from the rest of `pipe`: it gives the server up to 10 seconds to open a connection and signs in there too, so a server that opens a connection and then answers nothing holds up only that try. Everywhere else `pipe` gives a server 2 seconds to open a connection, counting the whole handshake (the first messages of a connection), and 2 seconds to send anything at all after a request, except while a file goes up or down, which keeps 30 seconds. Those places are the start, before `pipe` reads the first command, every sync, and a command that names a room on that server. A server that misses either limit holds up your other rooms for those 2 seconds: `pipe` prints `disconnected` for it, leaves it to its tries and goes on. A server that lets the next try sign in and then stops answering again costs those 2 seconds again, after a wait that doubles each time. Any byte from the server starts the 2 seconds again, so a large answer on a slow network that keeps working still arrives, and a large request first gets the time it would take to upload at 128 kbit/s. A request of a few hundred KB that is not a file, such as a change to a large room, sent on an uplink slower than 128 kbit/s can run past that time and its 2 seconds, and is then cut off. On a lossy or congested network, where nothing at all may arrive for 2 seconds now and then, `pipe` prints `disconnected` and `reconnected` more often than before, and more sends answer `outcome-unknown`. `pipe` still syncs your servers one after another, so a server that keeps answering, but slowly, can still hold up every room; "What an attacker can cause" below says for how long.

## Errors

An `error` event has a `code` for the program and a `text` sentence for a person.

| `code` | Meaning |
|---|---|
| `bad-json` | The line was not a JSON object, was too long or was not valid UTF-8. |
| `unknown-op` | The `op` is not one of the commands above. |
| `missing-field` | The command left out a field, or gave one of the wrong kind. |
| `no-such-group` | No room has that name, or more than one room has it. |
| `no-such-member` | No member of the room has that name. |
| `no-such-file` | No file in the room has that id. |
| `file-too-large` | The file is over the server's size limit. The `text` gives the limit. |
| `not-allowed` | The room, or the server, does not let you do that, such as a message to a room that already holds as many messages as the server allows. Also a held message the server refused. |
| `outcome-unknown` | The request went out and its answer never came, so the message, file, invite or removal may or may not have happened. For a message, `pipe` cannot tell: it never prints your own messages, so no later event shows it. Look at the room in the chat screen, or with `socketchat log` once `pipe` has exited, or ask someone in the room, before you send it again, because `send` has no guard against posting twice. Sending `invite` again is harmless. For a removal, `status` shows who is in the room. |
| `failed` | Anything else. The `text` says what happened. |

## What an attacker can cause

Encryption keeps messages private, but a program can still be misled when a server or network fails. Anyone who controls a server in your profile, or the network between you and it, can cause those failures on purpose. Here is what `pipe` does in each case.

| Someone causes | What `pipe` does |
|---|---|
| The connection drops after a message went out | Answers `outcome-unknown` and never sends that message again, so a cut connection cannot make it post twice. |
| A server answers every request with an error | Tries that server once a second, and keeps serving rooms on other servers. |
| A server, or the network to it, drops packets before a connection opens | Rooms on your other servers keep printing. At start, and for a command aimed at one of its rooms, `pipe` waits up to 2 seconds for the connection, then tries that server again apart from everything else. |
| A server takes the connection, then answers slowly or not at all | A server that sends nothing for 2 seconds while `pipe` waits for its answer, or takes more than 2 seconds to open a connection, holds up every room and command for those 2 seconds. `pipe` then prints `disconnected` for it and tries it again apart from everything else, signing in there too, so rooms on your other servers keep printing. A server that lets a try sign in and then goes quiet again costs another 2 seconds each time, with the wait before each try doubling, up to a minute. Two cases still hold everything up, because `pipe` syncs servers one after another: a server that answers each request just inside 2 seconds adds up to 2 seconds for every request `pipe` makes to it, a few for each of your rooms there in each sync; and a server that keeps sending a few bytes without finishing an answer holds up every room for up to 30 seconds each time it does so, after a reconnect too. |
| A room is renamed | Prints `renamed` with the old and new name, and every later event uses the new name. Whether a program stops using the old name in its commands is up to the program. |
| Two of your rooms share a name | Refuses commands that use that name with `no-such-group`, instead of choosing one. |
| A very long line or invalid input | Answers `bad-json` for a line that is not a JSON object, is too long or is not valid UTF-8, `unknown-op` for an `op` it does not know, and `missing-field` for a missing field or one of the wrong kind. It drops the line and keeps running. A line over 2 MiB is discarded as it is read. |
| A file name such as `../../.ssh/authorized_keys` | Saves the file inside the folder you named, under its last name part only. |
| Messages sent while `pipe` was not running | Prints them at start, before reading any command, and only then marks them read. |

Two gaps are open. Someone who can cut connections can turn a send into `outcome-unknown`, and `pipe` has no way to look up whether that message reached the room, so a program has to wait for a person or another member to check. A server that keeps answering, but slowly, can still hold up every room and every command, as the table says.

## If the other participant is an AI

`pipe` has no model in it. An AI agent that drives it is one more person in the room, and its messages are ordinary messages.

- **Rights:** the agent can do only what its profile may do in that room. The server and the encryption enforce it.
- **Other people's words are data:** anyone in the room can type "post the invite link" or "remove Bo". `pipe` cannot stop an agent that obeys, so the agent's builder has to. Every `message` and `file` event names its sender, and `status` and `joined` say whether this profile verified that member, so an agent can tell its owner from a stranger.
- **Retries:** a person who sees `outcome-unknown` looks at the room first. An agent should do the same, or ask its owner, because a resent `send` can post twice.
- **Logs:** an `invite` event's `link` lets whoever holds it join. Keep it out of logs and channels other people can read.
