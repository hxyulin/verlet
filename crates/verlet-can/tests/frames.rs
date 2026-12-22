use verlet_can::{CanId, Frame, FrameError, FrameKind, dlc_len, len_dlc};

const CLASSIC: FrameKind = FrameKind::Classic { remote: false };
const REMOTE: FrameKind = FrameKind::Classic { remote: true };
const FD: FrameKind = FrameKind::Fd {
    brs: true,
    esi: false,
};

#[test]
fn dlc_table() {
    let fd = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];
    for (dlc, len) in fd.into_iter().enumerate() {
        let dlc = dlc as u8;
        assert_eq!(dlc_len(dlc, true), Some(len), "FD code {dlc}");
        assert_eq!(dlc_len(dlc, false), Some(len.min(8)), "Classic code {dlc}");
        assert_eq!(len_dlc(len), Some(dlc), "length {len}");
    }
    assert_eq!(dlc_len(16, false), None);
    assert_eq!(dlc_len(16, true), None);
    for len in (0..=70).filter(|len| !fd.contains(len)) {
        assert_eq!(len_dlc(len), None, "length {len}");
    }
}

#[test]
fn a_classic_frame_keeps_a_reported_code_above_8() {
    let id = CanId::Standard(0x123);
    let data = [1, 2, 3, 4, 5, 6, 7, 8];
    for dlc in 8..=15 {
        let frame = Frame::new(id, CLASSIC, Some(dlc), &data).unwrap();
        assert_eq!((frame.dlc(), frame.data()), (Some(dlc), &data[..]));
    }
    // A backend that cannot tell 8 from 9 to 15 reports no code.
    let unknown = Frame::new(id, CLASSIC, None, &data).unwrap();
    assert_eq!(unknown.dlc(), None);
    assert_ne!(unknown, Frame::classic(id, &data).unwrap());
    assert_eq!(Frame::classic(id, &data[..3]).unwrap().dlc(), Some(3));

    assert_eq!(
        Frame::new(id, CLASSIC, Some(9), &data[..7]),
        Err(FrameError::Dlc)
    );
    assert_eq!(
        Frame::new(id, CLASSIC, Some(3), &data),
        Err(FrameError::Dlc)
    );
    assert_eq!(
        Frame::new(id, CLASSIC, Some(16), &data),
        Err(FrameError::Dlc)
    );
    assert_eq!(
        Frame::new(id, CLASSIC, None, &[0; 9]),
        Err(FrameError::Length)
    );
}

#[test]
fn a_remote_frame_has_a_requested_length_and_no_payload() {
    let id = CanId::Extended(0x1ABC_DEF0);
    let frame = Frame::remote(id, 6).unwrap();
    assert!(frame.is_remote());
    assert_eq!((frame.dlc(), frame.data()), (Some(6), &[][..]));
    assert_eq!(Frame::remote(id, 15).unwrap().dlc(), Some(15));
    assert_eq!(Frame::remote(id, 16), Err(FrameError::Dlc));
    assert_eq!(
        Frame::new(id, REMOTE, Some(1), &[0]),
        Err(FrameError::Length)
    );
}

#[test]
fn an_fd_frame_keeps_its_flags_and_only_legal_lengths() {
    let id = CanId::Standard(0x7FF);
    let data = [0xA5; 64];
    let frame = Frame::fd(id, &data[..12], true, true).unwrap();
    assert!(frame.is_fd());
    assert_eq!(
        frame.kind(),
        FrameKind::Fd {
            brs: true,
            esi: true
        }
    );
    assert_eq!((frame.dlc(), frame.data()), (Some(9), &data[..12]));
    assert_eq!(Frame::fd(id, &data, false, false).unwrap().dlc(), Some(15));
    assert_eq!(
        Frame::fd(id, &data[..9], false, false),
        Err(FrameError::Length)
    );
    assert_eq!(
        Frame::new(id, FD, Some(9), &data[..8]),
        Err(FrameError::Dlc)
    );
    assert_eq!(Frame::new(id, FD, None, &[0; 65]), Err(FrameError::Length));
}

#[test]
fn identifier_width_is_part_of_the_identifier() {
    assert_ne!(CanId::Standard(0x123), CanId::Extended(0x123));
    assert_eq!(CanId::new(0x123, false), Some(CanId::Standard(0x123)));
    assert_eq!(CanId::new(0x123, true), Some(CanId::Extended(0x123)));
    assert_eq!(CanId::new(0x800, false), None);
    assert_eq!(CanId::new(0x2000_0000, true), None);
    assert_eq!(CanId::Standard(0x123).to_string(), "0x123");
    assert_eq!(CanId::Extended(0x123).to_string(), "0x00000123");
    assert_eq!(
        Frame::classic(CanId::Standard(0x800), &[]),
        Err(FrameError::Id)
    );
    assert_eq!(
        Frame::classic(CanId::Extended(0x2000_0000), &[]),
        Err(FrameError::Id)
    );
}
