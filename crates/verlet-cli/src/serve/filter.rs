//! Which requests a paired browser may send to the daemon.

use verlet_daemon::SessionId;
use verlet_daemon::pb::{self, reply, request};

pub(super) enum Verdict {
    /// Rebuilt from the fields this filter knows.
    Forward(pb::Request),
    /// The reply to return without asking the daemon.
    Deny(pb::Message),
}

/// Allow reads of the served session only. Every pattern names all fields of
/// its message, so a new field fails to compile here until someone decides
/// whether a browser may set it.
pub(super) fn check(request: pb::Request, session: SessionId) -> Verdict {
    use request::Body as B;
    let pb::Request { id, body } = request;
    let body = match body {
        Some(B::Open(pb::Open {
            session: named,
            token,
        })) => {
            let pinned = pb::SessionRef {
                instance: session.instance.to_string(),
                number: session.number,
            };
            if !token.is_empty() || named.is_some_and(|named| named != pinned) {
                return deny(id, "this link opens only the session it was created for");
            }
            B::Open(pb::Open {
                session: Some(pinned),
                token: Vec::new(),
            })
        }
        Some(B::Close(pb::Close { handle })) => B::Close(pb::Close { handle }),
        Some(B::Catalog(pb::GetCatalog {
            handle,
            offset,
            include_can: _,
        })) => B::Catalog(pb::GetCatalog {
            handle,
            offset,
            include_can: false,
        }),
        Some(B::Read(pb::Read {
            handle,
            capability,
            selection,
        })) => B::Read(pb::Read {
            handle,
            capability,
            selection,
        }),
        Some(B::ReadMany(pb::ReadMany {
            handle,
            capabilities,
        })) => B::ReadMany(pb::ReadMany {
            handle,
            capabilities,
        }),
        Some(B::Watch(pb::Watch {
            handle,
            capability,
            selection,
            rate_hz,
            binding,
            clock,
        })) => B::Watch(pb::Watch {
            handle,
            capability,
            selection,
            rate_hz,
            binding,
            clock,
        }),
        Some(B::Unwatch(pb::Unwatch { watch })) => B::Unwatch(pb::Unwatch { watch }),
        Some(B::Status(pb::GetDiagnostics { handle })) => B::Status(pb::GetDiagnostics { handle }),
        Some(B::Diagnostics(pb::GetDiagnostics { handle })) => {
            B::Diagnostics(pb::GetDiagnostics { handle })
        }
        // An absent body is an operation this build does not know.
        None
        | Some(
            B::Sessions(_)
            | B::Overview(_)
            | B::ListProbes(_)
            | B::ListSerialPorts(_)
            | B::Attach(_)
            | B::Detach(_)
            | B::LinkedRecording(_)
            | B::OpenTrace(_)
            | B::ReadTrace(_)
            | B::ReadRtt(_)
            | B::ReadSerial(_)
            | B::ReadCanStats(_)
            | B::ReadCan(_)
            | B::AddProbeSignals(_)
            | B::AddRamEdits(_)
            | B::Write(_)
            | B::Invoke(_)
            | B::Replace(_)
            | B::Parameter(_)
            | B::Permit(_)
            | B::Journal(_)
            | B::PollJournal(_)
            | B::Release(_)
            | B::StartRecording(_)
            | B::StartCanRecording(_)
            | B::Recordings(_)
            | B::StopRecording(_)
            | B::Board(_)
            | B::BoardMemory(_)
            | B::BoardRegister(_)
            | B::BoardFaults(_)
            | B::CaptureCore(_)
            | B::FinishCapture(_)
            | B::ControlBoard(_)
            | B::StageImage(_)
            | B::FlashBoard(_)
            | B::PlanImage(_)
            | B::IdentifyBoard(_)
            | B::FlashIdentified(_),
        ) => return deny(id, "a browser can only read the served session"),
    };
    Verdict::Forward(pb::Request {
        id,
        body: Some(body),
    })
}

fn deny(id: u64, message: &str) -> Verdict {
    Verdict::Deny(pb::Message {
        body: Some(pb::message::Body::Reply(pb::Reply {
            id,
            body: Some(reply::Body::Error(verlet_recording::wire::pb::Failure {
                code: "permission_denied".into(),
                message: message.into(),
            })),
        })),
    })
}

#[cfg(test)]
mod tests {
    use prost::Message as _;
    use verlet_daemon::Uuid;

    use super::*;

    const SESSION: SessionId = SessionId {
        instance: Uuid::from_u128(7),
        number: 3,
    };

    fn pinned() -> pb::SessionRef {
        pb::SessionRef {
            instance: SESSION.instance.to_string(),
            number: SESSION.number,
        }
    }

    fn forwarded(body: request::Body) -> request::Body {
        match check(
            pb::Request {
                id: 9,
                body: Some(body),
            },
            SESSION,
        ) {
            Verdict::Forward(pb::Request {
                id: 9,
                body: Some(body),
            }) => body,
            _ => panic!("expected the request to pass"),
        }
    }

    fn denied(body: Option<request::Body>) {
        let Verdict::Deny(message) = check(pb::Request { id: 9, body }, SESSION) else {
            panic!("expected a refusal");
        };
        let Some(pb::message::Body::Reply(reply)) = message.body else {
            panic!("expected a reply");
        };
        assert_eq!(reply.id, 9);
        let Some(reply::Body::Error(failure)) = reply.body else {
            panic!("expected a failure");
        };
        assert_eq!(failure.code, "permission_denied");
    }

    #[test]
    fn an_open_names_only_the_served_session_and_carries_no_token() {
        use request::Body as B;
        let open = |session, token: &[u8]| {
            B::Open(pb::Open {
                session,
                token: token.to_vec(),
            })
        };
        let expected = open(Some(pinned()), b"");
        assert_eq!(forwarded(open(None, b"")), expected);
        assert_eq!(forwarded(open(Some(pinned()), b"")), expected);

        let mut other = pinned();
        other.number += 1;
        denied(Some(open(Some(other), b"")));
        let mut foreign = pinned();
        foreign.instance = Uuid::from_u128(8).to_string();
        denied(Some(open(Some(foreign), b"")));
        denied(Some(open(Some(pb::SessionRef::default()), b"")));
        denied(Some(open(None, &[0; 16])));
        denied(Some(open(Some(pinned()), &[1])));
    }

    #[test]
    fn a_browser_cannot_request_observer_addresses() {
        let mut page = pb::GetCatalog {
            handle: 4,
            offset: Some(0),
            include_can: true,
        };
        let sent = forwarded(request::Body::Catalog(page));
        page.include_can = false;
        assert_eq!(sent, request::Body::Catalog(page));
    }

    #[test]
    fn reads_pass_unchanged() {
        use request::Body as B;
        let selection = vec![verlet_recording::wire::pb::Selector::default()];
        for body in [
            B::Close(pb::Close { handle: 4 }),
            B::Catalog(pb::GetCatalog {
                handle: 4,
                offset: Some(32),
                include_can: false,
            }),
            B::Read(pb::Read {
                handle: 4,
                capability: "motor.state".into(),
                selection: selection.clone(),
            }),
            B::ReadMany(pb::ReadMany {
                handle: 4,
                capabilities: vec!["a".into(), "b".into()],
            }),
            B::Watch(pb::Watch {
                handle: 4,
                capability: "motor.state".into(),
                selection,
                rate_hz: 100,
                binding: Some("telemetry".into()),
                clock: Some("target".into()),
            }),
            B::Unwatch(pb::Unwatch { watch: 2 }),
            B::Status(pb::GetDiagnostics { handle: 4 }),
            B::Diagnostics(pb::GetDiagnostics { handle: 4 }),
        ] {
            assert_eq!(forwarded(body.clone()), body);
        }
    }

    #[test]
    fn every_other_operation_is_refused() {
        use request::Body as B;
        let call = pb::Call {
            handle: 4,
            capability: "motor.config".into(),
            input: None,
        };
        let recording = pb::StartRecording {
            handle: 4,
            file: "/tmp/trial.mcap".into(),
            count: None,
            streams: Vec::new(),
        };
        for body in [
            B::Sessions(pb::Sessions {}),
            B::ListProbes(pb::ListProbes {}),
            B::ListSerialPorts(pb::ListSerialPorts {}),
            B::Attach(pb::Attach::default()),
            B::Detach(pb::Detach {
                session: Some(pinned()),
                token: Vec::new(),
            }),
            B::LinkedRecording(recording.clone()),
            B::OpenTrace(pb::OpenTrace { handle: 4 }),
            B::ReadTrace(pb::Resource { id: 1 }),
            B::ReadRtt(pb::ReadRtt::default()),
            B::ReadSerial(pb::ReadSerial::default()),
            B::ReadCanStats(pb::ReadCanStats::default()),
            B::ReadCan(pb::ReadCan::default()),
            B::AddProbeSignals(pb::AddProbeSignals::default()),
            B::AddRamEdits(pb::AddProbeSignals::default()),
            B::Write(call.clone()),
            B::Invoke(call.clone()),
            B::Replace(pb::Replace {
                call: Some(call),
                baseline: None,
                permit: None,
            }),
            B::Parameter(pb::ReadParameter::default()),
            B::Permit(pb::Done {}),
            B::Journal(pb::OpenJournal { handle: 4 }),
            B::PollJournal(pb::Resource { id: 1 }),
            B::Release(pb::Resource { id: 1 }),
            B::StartRecording(recording),
            B::StartCanRecording(pb::StartCanRecording::default()),
            B::Recordings(pb::GetRecordings::default()),
            B::StopRecording(pb::StopRecording::default()),
            B::Board(pb::GetBoard::default()),
            B::BoardMemory(pb::ReadBoardMemory::default()),
            B::BoardRegister(pb::ReadBoardRegister::default()),
            B::BoardFaults(pb::GetBoard::default()),
            B::CaptureCore(pb::CaptureCore::default()),
            B::FinishCapture(pb::FinishCapture::default()),
            B::ControlBoard(pb::ControlBoard::default()),
            B::StageImage(pb::StageImage::default()),
            B::FlashBoard(pb::FlashBoard::default()),
            B::PlanImage(pb::PlanImage::default()),
            B::Overview(pb::GetOverview::default()),
            B::IdentifyBoard(pb::GetBoard::default()),
            B::FlashIdentified(pb::FlashBoard::default()),
        ] {
            denied(Some(body));
        }
        denied(None);
    }

    #[test]
    fn an_operation_from_a_newer_protocol_decodes_without_a_body() {
        // Field 99 holds a message this build has no variant for.
        let bytes = [0x08, 0x09, 0x9a, 0x06, 0x00];
        let request = pb::Request::decode(&bytes[..]).unwrap();
        assert_eq!(request.id, 9);
        denied(request.body);
    }
}
