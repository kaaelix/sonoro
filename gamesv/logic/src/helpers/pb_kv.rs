use std::collections::HashSet;
use std::io;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sonoro_common::fs::FileSystem;
use sonoro_proto::pb::{
    ClientStorageInfo, ClientStorageInfoDataOneof, ClientStorageLongData, ClientStorageStringData,
};
use sonoro_proto::wire::PbMessage;

use crate::component::player::PlayerProgressComponent;

/// Encodes a protobuf sub-message as base64 in `PlayerProgressComponent` without saving to disk.
pub fn set_msg<M: PbMessage>(
    pc: &mut PlayerProgressComponent,
    key: &str,
    msg: &M,
) {
    let b64 = STANDARD.encode(msg.encode_to_vec());
    pc.info.set_key_str(key, &b64);
}

/// Encodes a protobuf sub-message as base64 and persists it in `PlayerProgressComponent`.
pub fn save_msg<M: PbMessage>(
    dirty_saves: &mut crate::schedulers::DirtySaveQueue,
    pc: &mut PlayerProgressComponent,
    key: &str,
    msg: &M,
) -> io::Result<()> {
    set_msg(pc, key, msg);
    dirty_saves.mark_progress_dirty();
    Ok(())
}

/// Decodes a persisted protobuf sub-message from `PlayerProgressComponent`, or `None` if unset/corrupt.
pub fn load_msg<M: PbMessage>(pc: &PlayerProgressComponent, key: &str) -> Option<M> {
    let b64 = pc.info.get_key_str(key);
    if b64.is_empty() {
        return None;
    }
    let bytes = STANDARD.decode(b64).ok()?;
    M::decode(&bytes).ok()
}

/// Decodes all persisted protobuf sub-messages whose progress string key starts with `prefix`.
pub fn load_msgs_by_prefix<M: PbMessage>(pc: &PlayerProgressComponent, prefix: &str) -> Vec<M> {
    let mut out = Vec::new();
    for entry in &pc.info.dynamic.strs {
        if !entry.key.starts_with(prefix) || entry.val.is_empty() {
            continue;
        }
        if let Ok(bytes) = STANDARD.decode(&entry.val)
            && let Ok(msg) = M::decode(&bytes)
        {
            out.push(msg);
        }
    }
    out
}

/// Persists `msg_opt` under `key` when present.
pub fn persist_opt_msg<M: PbMessage>(
    dirty_saves: &mut crate::schedulers::DirtySaveQueue,
    pc: &mut PlayerProgressComponent,
    key: &str,
    msg_opt: Option<&M>,
) -> io::Result<()> {
    if let Some(msg) = msg_opt {
        save_msg(dirty_saves, pc, key, msg)?;
    }
    Ok(())
}

/// Persists an integer value under a formatted `prefix:id` key and queues `PlayerProgressComponent` save.
pub fn persist_int(
    dirty_saves: &mut crate::schedulers::DirtySaveQueue,
    pc: &mut PlayerProgressComponent,
    key: &str,
    val: i64,
) -> io::Result<()> {
    pc.info.set_key_int(key, val);
    dirty_saves.mark_progress_dirty();
    Ok(())
}

/// Persists a string value under a formatted key and queues `PlayerProgressComponent` save.
pub fn persist_str(
    dirty_saves: &mut crate::schedulers::DirtySaveQueue,
    pc: &mut PlayerProgressComponent,
    key: &str,
    val: &str,
) -> io::Result<()> {
    pc.info.set_key_str(key, val);
    dirty_saves.mark_progress_dirty();
    Ok(())
}

/// Persists a one-time claim/flag key and queues `PlayerProgressComponent` save.
pub fn persist_claim(
    dirty_saves: &mut crate::schedulers::DirtySaveQueue,
    pc: &mut PlayerProgressComponent,
    key: &str,
) -> io::Result<()> {
    let _ = pc.info.mark_claim(key);
    dirty_saves.mark_progress_dirty();
    Ok(())
}

/// Appends persisted `ClientStorageInfo` entries (`cstorage:msg:*`, `cstorage:i:*`, `cstorage:s:*`)
/// without duplicating `SystemId`s.
pub fn append_stored_client_storage_infos(
    progress_comp: &PlayerProgressComponent,
    infos: &mut Vec<ClientStorageInfo>,
) {
    let mut seen_sys: HashSet<i32> = infos.iter().map(|existing| existing.SystemId).collect();

    for entry in &progress_comp.info.dynamic.strs {
        let Some(rest) = entry.key.strip_prefix("cstorage:msg:") else {
            continue;
        };
        let Ok(sys_id) = rest.parse::<i32>() else {
            continue;
        };
        if seen_sys.contains(&sys_id) {
            continue;
        }
        if let Some(msg) = load_msg::<ClientStorageInfo>(progress_comp, &entry.key) {
            seen_sys.insert(sys_id);
            infos.push(msg);
        }
    }

    for entry in &progress_comp.info.dynamic.ints {
        let Some(rest) = entry.key.strip_prefix("cstorage:i:") else {
            continue;
        };
        let Ok(sys_id) = rest.parse::<i32>() else {
            continue;
        };
        if !seen_sys.insert(sys_id) {
            continue;
        }
        infos.push(ClientStorageInfo {
            SystemId: sys_id,
            Data: Some(ClientStorageInfoDataOneof::LongData(ClientStorageLongData {
                Data: entry.val,
            })),
        });
    }

    for entry in &progress_comp.info.dynamic.strs {
        let Some(rest) = entry.key.strip_prefix("cstorage:s:") else {
            continue;
        };
        let Ok(sys_id) = rest.parse::<i32>() else {
            continue;
        };
        if !seen_sys.insert(sys_id) {
            continue;
        }
        infos.push(ClientStorageInfo {
            SystemId: sys_id,
            Data: Some(ClientStorageInfoDataOneof::StringData(
                ClientStorageStringData {
                    Data: entry.val.as_bytes().to_vec(),
                },
            )),
        });
    }
}
