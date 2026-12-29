//! Salvage only complete, CRC-checked chunks. Normal playback remains strict.
use crate::{
    EVENT_SCHEMA, Error, MAX_BYTES, MAX_EVENTS, MAX_FRAME, Recording, SCHEMA, capture,
    wire::{Body, Finish, Frame},
};
use mcap::records::{MessageHeader, op};
use prost::Message;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    sync::Arc,
};
#[cfg(not(target_arch = "wasm32"))]
use std::{fs::File, io::Write, path::Path};

// A writer can die while the last compressed chunk still has placeholder
// lengths. Do not let the decoder emit even one message from that chunk.
fn prefix(file: &mut (impl Read + Seek)) -> Result<u64, Error> {
    let size = file.seek(SeekFrom::End(0))?;
    let mut end = mcap::MAGIC.len() as u64;
    let mut last = None;
    while size.saturating_sub(end) >= 9 {
        file.seek(SeekFrom::Start(end))?;
        let mut header = [0; 9];
        file.read_exact(&mut header)?;
        let len = u64::from_le_bytes(header[1..].try_into().unwrap());
        if len > size - end - 9 || len == 0 {
            break;
        }
        end += 9 + len;
        match header[0] {
            op::HEADER | op::MESSAGE_INDEX => {}
            op::CHUNK => last = Some(end),
            op::DATA_END => {
                // If only the summary was truncated we can rebuild it too.
                if size >= 8 {
                    file.seek(SeekFrom::End(-8))?;
                    let mut tail = [0; 8];
                    file.read_exact(&mut tail)?;
                    if tail == mcap::MAGIC {
                        return Err(Error::Invalid("file already finalized, use replay"));
                    }
                }
                break;
            }
            _ => return Err(Error::Invalid("expected a chunked Verlet watch recording")),
        }
    }
    file.rewind()?;
    last.ok_or(Error::Invalid("no complete checkpoint to recover"))
}

/// Quick check for a truncated file with at least one complete chunk.
/// Only [`salvage`] verifies the checksums, stream types and available events.
pub fn has_checkpoint(mut source: impl Read + Seek) -> bool {
    prefix(&mut source).is_ok()
}

/// Rebuild a truncated watch recording under a new name, as [`salvage`] does.
/// Returns the number of sample and gap events.
///
/// # Errors
/// Fails like [`salvage`], or on an existing destination.
#[cfg(not(target_arch = "wasm32"))]
pub fn recover(source: impl AsRef<Path>, destination: impl AsRef<Path>) -> Result<usize, Error> {
    let (bytes, events) = salvage(File::open(source)?)?;
    let output = destination.as_ref();
    let directory = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(output).map_err(|e| e.error)?;
    Ok(events)
}

/// The complete part of a truncated watch recording as a new file, and its
/// number of sample and gap events. Open streams get a
/// `recording_interrupted` diagnostic.
///
/// # Errors
/// Fails on damaged complete chunks, unsupported recordings or a prefix that
/// does not pass normal replay validation.
pub fn salvage(mut input: impl Read + Seek) -> Result<(Vec<u8>, usize), Error> {
    let length = prefix(&mut input)?;
    let mut writer = capture::writer_to(Cursor::new(Vec::new()))?;
    let opts = mcap::sans_io::LinearReaderOptions::default()
        .with_record_length_limit(8 * 1024 * 1024)
        .with_validate_chunk_crcs(true);
    let mut source = BufReader::new(input.take(length));
    let reader = mcap::io::MessageReader::new_with_options(&mut source, opts);
    let mut open = BTreeSet::new();
    let mut channels = BTreeMap::new();
    let mut last = 0;
    let mut bytes = 0;
    for (index, item) in reader.enumerate() {
        let msg = match item {
            Err(mcap::McapError::UnexpectedEof) => break,
            other => other?,
        };
        bytes += msg.data.len();
        if msg.data.len() > MAX_FRAME || bytes > MAX_BYTES + MAX_FRAME || index >= MAX_EVENTS + 2048
        {
            return Err(Error::Invalid("capture exceeds recovery budget"));
        }
        match msg.channel.schema.as_ref().map(|s| s.name.as_str()) {
            Some(SCHEMA) => {
                let frame = Frame::decode(msg.data.as_ref())
                    .map_err(|_| Error::Invalid("invalid Verlet frame"))?;
                match frame.body {
                    Some(Body::Start(_)) => {
                        open.insert(msg.channel.id);
                    }
                    Some(Body::Finish(_)) => {
                        open.remove(&msg.channel.id);
                    }
                    _ => {}
                }
            }
            Some(EVENT_SCHEMA) => {}
            _ => return Err(Error::Invalid("recovery supports watch recordings only")),
        }
        last = msg.log_time;
        // The reader shares an immutable channel between messages. Avoid
        // hashing the full protobuf descriptor for every single sample.
        // Pass any new declaration through the writer's conflict checks.
        let id = msg.channel.id;
        if channels
            .get(&id)
            .is_some_and(|known| Arc::ptr_eq(known, &msg.channel))
        {
            writer.write_to_known_channel(
                &MessageHeader {
                    channel_id: id,
                    sequence: msg.sequence,
                    log_time: msg.log_time,
                    publish_time: msg.publish_time,
                },
                &msg.data,
            )?;
        } else {
            writer.write(&msg)?;
            channels.insert(id, msg.channel);
        }
    }
    for id in open {
        capture::write(&mut writer, id, last, &Frame {
            body: Some(Body::Finish(Finish {
                code: "recording_interrupted".into(),
                message: "Recording interrupted. Data after the last complete checkpoint may be missing.".into(),
            })),
            ..Default::default()
        })?;
    }
    writer.finish()?;
    let bytes = writer.into_inner().into_inner();
    let recording = Recording::from_reader(bytes.as_slice())?;
    let events = recording.seek(0).len();
    if events == 0
        && recording.trigger().is_none()
        && recording.changes().is_empty()
        && recording.diagnostics().is_empty()
    {
        return Err(Error::Invalid("no events in complete checkpoints"));
    }
    Ok((bytes, events))
}

#[test]
fn recover_a_process_interruption_without_replacing_either_file() {
    use crate::{Capture, Request};
    use web_time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.mcap");
    let interrupted = dir.path().join("interrupted.mcap");
    let copy = dir.path().join("saved.mcap");
    let mut target = verlet_core::demo::target().unwrap();
    let capture = Capture::subscribe(
        &target.open().unwrap(),
        [Request {
            id: "sim.speed".parse().unwrap(),
            selection: vec![],
            options: verlet_core::WatchOptions::new(100),
            origin_json: None,
        }],
    )
    .unwrap();
    target.sample_due();
    capture
        .write_with_progress(&path, None, |stats| {
            if stats.samples == 0 {
                return false;
            }
            // The sample is counted before its checkpoint reaches the file.
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let mut bytes = std::fs::read(&path).unwrap();
                bytes.extend_from_slice(&[op::CHUNK, 99, 0, 0, 0, 0, 0, 0, 0, 1, 2]);
                std::fs::write(&interrupted, bytes).unwrap();
                match recover(&interrupted, dir.path().join("probe.mcap")) {
                    Ok(_) => break,
                    Err(e) => assert!(Instant::now() < deadline, "no checkpoint: {e}"),
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            true
        })
        .unwrap();
    assert!(!has_checkpoint(File::open(&path).unwrap()));
    assert!(has_checkpoint(File::open(&interrupted).unwrap()));
    assert!(recover(&path, &copy).is_err());
    let original = std::fs::read(&interrupted).unwrap();
    assert!(Recording::open(&interrupted).is_err());
    assert_eq!(recover(&interrupted, &copy).unwrap(), 1);
    assert!(recover(&interrupted, &copy).is_err());
    assert_eq!(original, std::fs::read(&interrupted).unwrap());
    let playable = Recording::open(&copy).unwrap();
    assert_eq!(
        playable.streams()[0].failure.as_ref().unwrap().0,
        "recording_interrupted"
    );
    assert_eq!(playable.seek(0).len(), 1);
    let mut corrupt = original;
    let mut pos = 8;
    while corrupt[pos] != op::CHUNK {
        pos += 9 + u64::from_le_bytes(corrupt[pos + 1..pos + 9].try_into().unwrap()) as usize;
    }
    corrupt[pos + 9 + 24] ^= 1; // uncompressed CRC
    std::fs::write(&interrupted, corrupt).unwrap();
    let invalid = dir.path().join("bad.mcap");
    assert!(recover(&interrupted, &invalid).is_err());
    assert!(!invalid.exists());
}
