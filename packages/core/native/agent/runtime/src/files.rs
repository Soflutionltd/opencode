//! Read an already authorized file in the local environment only.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

pub fn read(path: &Path, offset: u64, length: Option<u64>) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    if offset != 0 {
        file.seek(SeekFrom::Start(offset))?;
    }
    let mut bytes = Vec::new();
    file.take(length.unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_ranges_stop_at_eof() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let all = std::fs::read(&path).unwrap();
        assert_eq!(read(&path, 0, None).unwrap(), all);
        assert_eq!(read(&path, 1, Some(3)).unwrap(), &all[1..4]);
        assert_eq!(read(&path, 1, Some(u64::MAX)).unwrap(), &all[1..]);
        assert!(
            read(&path, all.len() as u64 + 1, Some(1))
                .unwrap()
                .is_empty()
        );
    }
}
