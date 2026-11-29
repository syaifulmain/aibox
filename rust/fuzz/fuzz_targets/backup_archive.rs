#![no_main]

use libfuzzer_sys::fuzz_target;

const TAR_BLOCK_BYTES: usize = 512;
const MAX_MEMBERS: usize = 64;

struct TarMember<'a> {
    name: String,
    data: &'a [u8],
}

fn trim_nul(raw: &[u8]) -> &[u8] {
    match raw.iter().position(|b| *b == 0) {
        Some(end) => &raw[..end],
        None => raw,
    }
}

/// Parses a tar octal size field; returns `None` for non-octal values so a
/// hostile header cannot make the walker panic.
fn parse_tar_size(raw: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(trim_nul(raw)).ok()?.trim();
    if text.is_empty() {
        return Some(0);
    }
    usize::from_str_radix(text, 8).ok()
}

fn next_block_offset(data_start: usize, size: usize) -> usize {
    let padded_blocks = size / TAR_BLOCK_BYTES + usize::from(size % TAR_BLOCK_BYTES != 0);
    data_start.saturating_add(padded_blocks.saturating_mul(TAR_BLOCK_BYTES))
}

fn pax_path(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    for line in text.split('\n') {
        if let Some(path) = line.strip_prefix("path=") {
            if !path.is_empty() {
                return Some(path.to_string());
            }
        }
    }
    None
}

/// Walks tar headers well enough to recover member names and payloads from
/// arbitrary, possibly truncated archives. The production extractor is GNU
/// `tar`; this mirrors the names it would list before `is_safe_archive_member`
/// checks them.
fn tar_members(data: &[u8]) -> Vec<TarMember<'_>> {
    let mut members = Vec::new();
    let mut offset = 0;
    let mut pending_name: Option<String> = None;

    while offset + TAR_BLOCK_BYTES <= data.len() && members.len() < MAX_MEMBERS {
        let header = &data[offset..offset + TAR_BLOCK_BYTES];
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let Some(size) = parse_tar_size(&header[124..136]) else {
            break;
        };
        let typeflag = header[156];
        let data_start = offset + TAR_BLOCK_BYTES;
        let data_end = data_start.saturating_add(size).min(data.len());
        let payload = &data[data_start..data_end];

        match typeflag {
            // Long-name, long-link, and pax extension records describe the next
            // member instead of being members themselves.
            b'L' | b'K' | b'x' | b'g' => {
                if typeflag == b'L' {
                    pending_name = Some(String::from_utf8_lossy(trim_nul(payload)).into_owned());
                } else if typeflag == b'x' {
                    if let Some(name) = pax_path(payload) {
                        pending_name = Some(name);
                    }
                }
                offset = next_block_offset(data_start, size);
                continue;
            }
            _ => {}
        }

        let mut name = String::from_utf8_lossy(trim_nul(&header[0..100])).into_owned();
        let prefix = String::from_utf8_lossy(trim_nul(&header[345..500])).into_owned();
        if &header[257..262] == b"ustar" && !prefix.is_empty() && !name.is_empty() {
            name = format!("{prefix}/{name}");
        }
        if let Some(overridden) = pending_name.take() {
            name = overridden;
        }

        members.push(TarMember {
            name,
            data: payload,
        });
        offset = next_block_offset(data_start, size);
    }

    members
}

fuzz_target!(|data: &[u8]| {
    let magic = &data[..data.len().min(4)];
    for name in ["backup.tar.gz", "backup.tar.zst", "backup.tar"] {
        let _ = aibox_core::backup::validate_legacy_archive_header_for_fuzz(name, magic);
    }

    for member in tar_members(data) {
        let _ = aibox_core::backup::is_safe_archive_member(&member.name);
        if member.name.ends_with(".manifest.json") {
            let _ = aibox_core::backup::read_backup_manifest_bytes_for_fuzz(member.data);
        }
    }
});
