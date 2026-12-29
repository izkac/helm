//! Checked parsing of Apple's four-byte-packed fixed attribute replies.

use super::{FolderIdentity, IdentityBirthTime, IdentityPlatform, IdentityUnsupported};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PolicyError {
    InvalidData,
    Unsupported(IdentityUnsupported),
}

fn field<const N: usize>(buffer: &[u8], offset: usize) -> Result<[u8; N], PolicyError> {
    buffer
        .get(offset..offset + N)
        .and_then(|field| field.try_into().ok())
        .ok_or(PolicyError::InvalidData)
}

fn checked_reply(buffer: &[u8], length: usize) -> Result<(), PolicyError> {
    if buffer.len() != length || u32::from_ne_bytes(field(buffer, 0)?) as usize != length {
        return Err(PolicyError::InvalidData);
    }
    Ok(())
}

pub(super) fn volume_uuid(buffer: &[u8]) -> Result<[u8; 16], PolicyError> {
    checked_reply(buffer, 72)?;
    let returned = u32::from_ne_bytes(field(buffer, 8)?);
    let capabilities = u32::from_ne_bytes(field(buffer, 24)?);
    let valid = u32::from_ne_bytes(field(buffer, 40)?);
    if returned & 0x0002_0000 == 0 || capabilities & valid & 1 == 0 {
        return Err(PolicyError::Unsupported(IdentityUnsupported::FileSystem));
    }
    let uuid = field(buffer, 56)?;
    if returned & 0x0004_0000 == 0 || uuid == [0; 16] {
        return Err(PolicyError::Unsupported(IdentityUnsupported::NoVolumeKey));
    }
    Ok(uuid)
}

pub(super) fn root_birth_supported(buffer: &[u8]) -> Result<bool, PolicyError> {
    checked_reply(buffer, 72)?;
    let valid = u32::from_ne_bytes(field(buffer, 40)?);
    let capabilities = u32::from_ne_bytes(field(buffer, 24)?);
    // VOL_CAP_FMT_NO_ROOT_TIMES is a negative capability. Its valid bit must
    // be present and its value clear before a root's birth time can be trusted.
    Ok(valid & 0x20 != 0 && capabilities & 0x20 == 0)
}

pub(super) fn object_identity(
    buffer: &[u8],
    uuid: [u8; 16],
) -> Result<FolderIdentity, PolicyError> {
    checked_reply(buffer, 52)?;
    let returned = u32::from_ne_bytes(field(buffer, 4)?);
    if returned & 8 == 0 || u32::from_ne_bytes(field(buffer, 24)?) != 2 {
        return Err(PolicyError::Unsupported(IdentityUnsupported::NotAFolder));
    }
    if returned & 0x200 == 0 {
        return Err(PolicyError::Unsupported(IdentityUnsupported::NoReuseGuard));
    }
    if returned & 0x0200_0000 == 0 {
        return Err(PolicyError::Unsupported(IdentityUnsupported::FileSystem));
    }
    let seconds = i64::from_ne_bytes(field(buffer, 28)?);
    let nanos = i64::from_ne_bytes(field(buffer, 36)?);
    if seconds == 0 && nanos == 0 {
        return Err(PolicyError::Unsupported(IdentityUnsupported::NoReuseGuard));
    }
    let birth = u32::try_from(nanos)
        .ok()
        .and_then(|nanos| IdentityBirthTime::new(seconds, nanos).ok())
        .ok_or(PolicyError::Unsupported(IdentityUnsupported::NoReuseGuard))?;
    let object = u64::from_ne_bytes(field(buffer, 44)?);
    FolderIdentity::new(
        IdentityPlatform::MacOs,
        &uuid,
        &object.to_le_bytes(),
        Some(birth),
    )
    .map_err(|_| PolicyError::InvalidData)
}

pub(super) fn local_path(path: &[u8]) -> bool {
    path.starts_with(b"/")
        && !path.contains(&0)
        && !path.split(|byte| *byte == b'/').any(|part| part == b"..")
}

pub(super) fn volfs_path(volume: i32, object: u64) -> Option<Vec<u8>> {
    // XNU vfs_getrealpath parses a positive decimal first fsid word <= INT_MAX.
    (volume > 0 && object != 0).then(|| format!("/.vol/{volume}/{object}").into_bytes())
}

fn beneath<'a>(path: &'a [u8], root: &[u8]) -> Option<&'a [u8]> {
    let suffix = path.strip_prefix(root)?;
    if suffix.is_empty() || root.ends_with(b"/") {
        Some(suffix)
    } else {
        suffix.strip_prefix(b"/")
    }
}

pub(super) fn excluded(path: &[u8], root: &[u8], user_trash: &[u8]) -> bool {
    beneath(path, user_trash).is_some()
        || beneath(path, root).is_some_and(|relative| {
            relative.split(|byte| *byte == b'/').next() == Some(b".Trashes")
        })
        || path.split(|byte| *byte == b'/').any(|part| {
            [
                b".quickthorn-staging.".as_slice(),
                b".quickthorn-undo-v1.",
                b".quickthorn-undo-owner-v1.",
            ]
            .iter()
            .any(|prefix| part.starts_with(prefix))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume_reply(uuid: [u8; 16]) -> Vec<u8> {
        let mut reply = vec![0; 72];
        let length = reply.len() as u32;
        reply[..4].copy_from_slice(&length.to_ne_bytes());
        reply[8..12].copy_from_slice(&0x0006_0000_u32.to_ne_bytes());
        reply[24..28].copy_from_slice(&1_u32.to_ne_bytes());
        reply[40..44].copy_from_slice(&1_u32.to_ne_bytes());
        reply[56..72].copy_from_slice(&uuid);
        reply
    }

    #[test]
    fn folder_identity_macos_policy_volume_uuid_uses_packed_attribute_order() {
        let uuid = *b"fixture-volume01";
        let reply = volume_reply(uuid);
        assert_eq!(volume_uuid(&reply), Ok(uuid));
    }

    #[test]
    fn folder_identity_macos_policy_requires_valid_persistent_capability_and_real_uuid() {
        let reply = volume_reply(*b"fixture-volume01");
        for offset in [8, 24, 40] {
            let mut unsupported = reply.clone();
            unsupported[offset..offset + 4].fill(0);
            assert_eq!(
                volume_uuid(&unsupported),
                Err(PolicyError::Unsupported(IdentityUnsupported::FileSystem)),
                "missing capability or valid mask at {offset}"
            );
        }
        let mut missing_uuid = reply.clone();
        missing_uuid[8..12].copy_from_slice(&0x0002_0000_u32.to_ne_bytes());
        assert_eq!(
            volume_uuid(&missing_uuid),
            Err(PolicyError::Unsupported(IdentityUnsupported::NoVolumeKey))
        );
        let zero_uuid = volume_reply([0; 16]);
        assert_eq!(
            volume_uuid(&zero_uuid),
            Err(PolicyError::Unsupported(IdentityUnsupported::NoVolumeKey))
        );
        for length in 0..reply.len() {
            assert_eq!(volume_uuid(&reply[..length]), Err(PolicyError::InvalidData));
        }
        let mut wrong_length = reply;
        wrong_length[..4].copy_from_slice(&4_u32.to_ne_bytes());
        assert_eq!(volume_uuid(&wrong_length), Err(PolicyError::InvalidData));
    }

    fn object_reply(object: u64, seconds: i64, nanos: i64) -> Vec<u8> {
        let mut reply = vec![0; 52];
        let length = reply.len() as u32;
        reply[..4].copy_from_slice(&length.to_ne_bytes());
        reply[4..8].copy_from_slice(&0x0200_0208_u32.to_ne_bytes());
        reply[24..28].copy_from_slice(&2_u32.to_ne_bytes());
        reply[28..36].copy_from_slice(&seconds.to_ne_bytes());
        reply[36..44].copy_from_slice(&nanos.to_ne_bytes());
        reply[44..52].copy_from_slice(&object.to_ne_bytes());
        reply
    }

    #[test]
    fn folder_identity_macos_policy_object_retains_full_id_and_birth_guard() {
        let object = u64::from_le_bytes(*b"object01");
        let guard = super::super::IdentityBirthTime::new(1_700_000_001, 123_456_789).unwrap();
        let uuid = *b"fixture-volume01";
        let reply = object_reply(object, guard.seconds(), guard.nanos() as i64);
        let parsed = object_identity(&reply, uuid).unwrap();
        assert_eq!(parsed.object(), object.to_le_bytes());
        assert_eq!(parsed.volume(), uuid);
        assert_eq!(parsed.birth_time(), Some(guard));
    }

    #[test]
    fn folder_identity_macos_policy_native_paths_and_volfs_encoding() {
        assert!(local_path(b"/Users/fixture/non-utf8-\xff"));
        assert!(!local_path(b"Users/fixture"));
        assert!(!local_path(b"/Users/fi\0xture"));
        let volume = i32::from_ne_bytes([11, 2, 0, 0]);
        let object = u64::from_le_bytes(*b"object01");
        assert_eq!(
            volfs_path(volume, object),
            Some(format!("/.vol/{volume}/{object}").into_bytes())
        );
        for invalid in [0, -1, i32::MIN] {
            assert_eq!(volfs_path(invalid, object), None);
        }
        assert_eq!(volfs_path(volume, 0), None);
    }

    #[test]
    fn folder_identity_macos_policy_rejects_parent_escapes_before_native_calls() {
        for path in [b"/Users/../other".as_slice(), b"/../Users", b"/Users/.."] {
            assert!(!local_path(path), "escaping path {path:?}");
        }
        assert!(local_path(b"/Users/..ordinary"));
    }

    #[test]
    fn folder_identity_macos_policy_object_requires_returned_fields_and_directory() {
        let uuid = *b"fixture-volume01";
        let reply = object_reply(381, 1_700_000_001, 123_456_789);
        for (mask, reason) in [
            (0x0200_0200_u32, IdentityUnsupported::NotAFolder),
            (0x0200_0008, IdentityUnsupported::NoReuseGuard),
            (0x0000_0208, IdentityUnsupported::FileSystem),
        ] {
            let mut missing = reply.clone();
            missing[4..8].copy_from_slice(&mask.to_ne_bytes());
            assert_eq!(
                object_identity(&missing, uuid),
                Err(PolicyError::Unsupported(reason))
            );
        }
        let mut regular = reply;
        regular[24..28].copy_from_slice(&1_u32.to_ne_bytes());
        assert_eq!(
            object_identity(&regular, uuid),
            Err(PolicyError::Unsupported(IdentityUnsupported::NotAFolder))
        );
    }

    #[test]
    fn folder_identity_macos_policy_zero_creation_time_is_not_a_reuse_guard() {
        let reply = object_reply(381, 0, 0);
        assert_eq!(
            object_identity(&reply, *b"fixture-volume01"),
            Err(PolicyError::Unsupported(IdentityUnsupported::NoReuseGuard))
        );
    }

    #[test]
    fn folder_identity_macos_policy_root_birth_time_requires_known_reliability() {
        let mut reply = volume_reply(*b"fixture-volume01");
        assert_eq!(root_birth_supported(&reply), Ok(false));
        reply[40..44].copy_from_slice(&0x21_u32.to_ne_bytes());
        assert_eq!(root_birth_supported(&reply), Ok(true));
        reply[24..28].copy_from_slice(&0x21_u32.to_ne_bytes());
        assert_eq!(root_birth_supported(&reply), Ok(false));
    }

    #[test]
    fn folder_identity_macos_policy_excludes_exact_trash_and_reserved_components() {
        let root = b"/Volumes/fixture";
        let trash = b"/Users/fixture/.Trash";
        for path in [
            b"/Volumes/fixture/.Trashes/501/item".as_slice(),
            b"/Users/fixture/.Trash/item",
            b"/work/.quickthorn-staging.fixture/item",
            b"/work/.quickthorn-undo-v1.fixture/item",
            b"/work/.quickthorn-undo-owner-v1.fixture/item",
        ] {
            assert!(excluded(path, root, trash), "reserved path {path:?}");
        }
        for path in [
            b"/Volumes/fixture/.Trashes-other/item".as_slice(),
            b"/Volumes/fixture/work/.Trashes/item",
            b"/Users/fixture/.Trash-other/item",
            b"/work/Trash reports/item",
            b"/work/report-.quickthorn-staging.fixture/item",
            b"/Users/someone-else/.Trash/item",
        ] {
            assert!(!excluded(path, root, trash), "ordinary path {path:?}");
        }
    }
}
