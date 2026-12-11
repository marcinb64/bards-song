//! Cover images stored as plain files, one per distinct image.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use bards_core::{Cover, CoverImage, CoverStore, StorageError};

/// Keeps each image as `<id>.<extension>` in one directory. Files are named
/// by content, so saving an image that is already there does nothing.
#[derive(Debug)]
pub struct FsCoverStore {
    dir: PathBuf,
}

impl FsCoverStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, cover: Cover) -> PathBuf {
        self.dir
            .join(format!("{}.{}", cover.id(), cover.format().extension()))
    }
}

impl CoverStore for FsCoverStore {
    /// Writes to a temp file first, so a crash never leaves a truncated image
    /// under a valid name.
    fn save(&mut self, image: &CoverImage) -> Result<(), StorageError> {
        let path = self.path(image.cover());
        if path.exists() {
            return Ok(());
        }
        let write = || -> io::Result<()> {
            fs::create_dir_all(&self.dir)?;
            let tmp = path.with_extension("tmp");
            let mut file = fs::File::create(&tmp)?;
            file.write_all(image.bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, &path)
        };
        write().map_err(|err| StorageError(err.into()))
    }

    fn load(&self, cover: Cover) -> Result<Vec<u8>, StorageError> {
        let path = self.path(cover);
        fs::read(&path).map_err(|err| {
            StorageError(format!("cannot read cover image {}: {err}", path.display()).into())
        })
    }

    fn remove(&mut self, cover: Cover) -> Result<(), StorageError> {
        match fs::remove_file(self.path(cover)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(StorageError(err.into())),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_loads_and_removes_images() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = FsCoverStore::new(dir.path().join("covers"));
        let image = CoverImage::new(b"GIF89a-pixels".to_vec()).unwrap();

        store.save(&image).unwrap();
        store.save(&image).unwrap();

        assert_eq!(store.load(image.cover()).unwrap(), image.bytes());
        let files: Vec<_> = fs::read_dir(dir.path().join("covers"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(files, [format!("{}.gif", image.cover().id())]);

        store.remove(image.cover()).unwrap();
        store.remove(image.cover()).unwrap();
        assert!(store.load(image.cover()).is_err());
    }
}
