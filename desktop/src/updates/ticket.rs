//! 子进程只收签名清单和频道，不接收可执行文件名、目标路径或命令。
use super::flow::VerifiedUpdateCandidate;
use super::{
    verify_update_manifest, AttachmentKind, UpdateAttachment, UpdateChannel, UpdateVersion,
    MAX_UPDATE_MANIFEST_BYTES,
};
use std::io::{self, Read, Write};

pub(crate) struct Ticket {
    manifest: Vec<u8>,
    signature: Vec<u8>,
    preview: bool,
}

impl Ticket {
    pub(super) fn from_candidate(candidate: &VerifiedUpdateCandidate) -> Self {
        Self {
            manifest: candidate.manifest_json().to_vec(),
            signature: candidate.signature().to_vec(),
            preview: candidate.selected_channel() == crate::config::update::UpdateChannel::Preview,
        }
    }

    pub(super) fn matches_channel(&self, channel: crate::config::update::UpdateChannel) -> bool {
        self.preview == matches!(channel, crate::config::update::UpdateChannel::Preview)
    }

    pub(super) fn send(&self, output: &mut impl Write) -> io::Result<()> {
        if self.manifest.len() > MAX_UPDATE_MANIFEST_BYTES || self.signature.len() != 64 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        output.write_all(b"UMUP1")?;
        output.write_all(&[u8::from(self.preview)])?;
        output.write_all(&(self.manifest.len() as u32).to_le_bytes())?;
        output.write_all(&self.signature)?;
        output.write_all(&self.manifest)?;
        output.flush()
    }

    pub(super) fn receive(input: &mut impl Read) -> io::Result<Self> {
        let mut header = [0; 10];
        input.read_exact(&mut header)?;
        let size = u32::from_le_bytes(header[6..10].try_into().unwrap()) as usize;
        if &header[..5] != b"UMUP1"
            || header[5] > 1
            || !(1..=MAX_UPDATE_MANIFEST_BYTES).contains(&size)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut signature = vec![0; 64];
        input.read_exact(&mut signature)?;
        let mut manifest = vec![0; size];
        input.read_exact(&mut manifest)?;
        Ok(Self {
            manifest,
            signature,
            preview: header[5] == 1,
        })
    }

    pub(super) fn authenticate(
        &self,
        public: &[u8; 32],
        current: UpdateVersion,
        kind: AttachmentKind,
    ) -> io::Result<(UpdateVersion, UpdateAttachment)> {
        let signed = verify_update_manifest(public, &self.manifest, &self.signature)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let channel = if self.preview {
            UpdateChannel::Preview
        } else {
            UpdateChannel::Stable
        };
        if signed.version <= current || !channel.accepts(signed.version) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((signed.version, *signed.select_attachment(kind)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::UPDATE_SIGNATURE_PREFIX;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn child_rechecks_the_signed_version_channel_and_package_kind() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[27; 32]).unwrap();
        let public = key.public_key().as_ref().try_into().unwrap();
        let bytes=serde_json::to_vec(&serde_json::json!({
            "schema":1, "repository":"dacintliaoyuan/UM2API","target":"windows-x86_64","version":"1.1.0-rc.2","notes":"测试",
            "installer":{"name":"UM2API-Setup-x64.exe","size":5,"sha256":"a".repeat(64)},
            "portable":{"name":"UM2API-Windows-x64.zip","size":7,"sha256":"b".repeat(64)}
        })).unwrap();
        let mut message = UPDATE_SIGNATURE_PREFIX.to_vec();
        message.extend(&bytes);
        let original = Ticket {
            manifest: bytes,
            signature: key.sign(&message).as_ref().to_vec(),
            preview: true,
        };
        let mut stream = Vec::new();
        original.send(&mut stream).unwrap();
        let mut ticket = Ticket::receive(&mut &stream[..]).unwrap();
        for cut in [0, 5, 10, 65, 74, stream.len() - 1] {
            assert!(Ticket::receive(&mut &stream[..cut]).is_err());
        }
        stream[6..10].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Ticket::receive(&mut &stream[..]).is_err());
        let current = UpdateVersion::parse_installed("1.0.0").unwrap();
        let kind = AttachmentKind::Installer;
        let (new, attachment) = ticket.authenticate(&public, current, kind).unwrap();
        assert_eq!(attachment.size, 5);
        assert_eq!(
            ticket
                .authenticate(&public, current, AttachmentKind::Portable)
                .unwrap()
                .1
                .size,
            7
        );
        assert!(ticket.authenticate(&public, new, kind).is_err());
        assert!(ticket
            .authenticate(
                &public,
                UpdateVersion::parse_installed("1.1.0").unwrap(),
                kind
            )
            .is_err());
        ticket.preview = false;
        assert!(ticket.authenticate(&public, current, kind).is_err());
        ticket.preview = true;
        ticket.manifest.push(b' ');
        assert!(ticket.authenticate(&public, current, kind).is_err());
    }

    #[test]
    fn channel_preference_matches_preview_flag_in_both_branches() {
        use crate::config::update::UpdateChannel as Preference;

        let stable = Ticket {
            manifest: Vec::new(),
            signature: Vec::new(),
            preview: false,
        };
        assert!(stable.matches_channel(Preference::Stable));
        assert!(!stable.matches_channel(Preference::Preview));

        let preview = Ticket {
            preview: true,
            ..stable
        };
        assert!(preview.matches_channel(Preference::Preview));
        assert!(!preview.matches_channel(Preference::Stable));
    }
}
