//! The recognisers and their models. They are not part of the package: the user asks for
//! them once, they come from their makers, and every file is checked before it is kept or used.
use crate::Engine;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub struct Source {
    pub host: &'static str,
    pub path: &'static str,
    /// For the display of progress only.
    pub size: u64,
    /// The folder inside the archive. Without one, the download is the file itself.
    root: Option<&'static str>,
    /// Where its files go.
    pub folder: &'static str,
    files: &'static [(&'static str, &'static str)],
}
/// Both are under the Apache License 2.0.
const VOSK: [Source; 2] = [
    Source {
        host: "github.com",
        path: "/alphacep/vosk-api/releases/download/v0.3.45/vosk-win64-0.3.45.zip",
        size: 14_500_000,
        root: Some("vosk-win64-0.3.45/"),
        folder: "engine",
        files: &[
            (
                "libgcc_s_seh-1.dll",
                "201bf8a54ebb490f93ea4beb20740a483bf67036b90b5720f32d0c746a72d1e9",
            ),
            (
                "libstdc++-6.dll",
                "a1d96a848a567d7657e152cfe92e2fd62da412968cc11ec8bdb04bf20ebc5747",
            ),
            (
                "libvosk.dll",
                "9331c2f6a32cf77141af27c9750e79532718f51bbc2e3cea3c60f14ca4251e4e",
            ),
            (
                "libwinpthread-1.dll",
                "92caeb8a4ea281c674003462a233f3b445b685b0a6f93eb11254feda2dda9cde",
            ),
        ],
    },
    Source {
        host: "alphacephei.com",
        path: "/vosk/models/vosk-model-small-ja-0.22.zip",
        size: 50_000_000,
        root: Some("vosk-model-small-ja-0.22/"),
        folder: "ja",
        files: &[
            (
                "README",
                "258b3b4f34f943d317b0fbca0778cb2669a19e0df84bece557daac8f0c58d6fc",
            ),
            (
                "am/final.mdl",
                "1df788e2c183f7fb2474c876b987e28ce40cb198db4b1c2dcf094d9b8e3d44e2",
            ),
            (
                "conf/mfcc.conf",
                "cdb0d516e5b8886092f1d840c628107703a65b571dc3b16b888a9a3978958b96",
            ),
            (
                "conf/model.conf",
                "d8d91d310a9659fed2d89f8ea4996af6163a43c3ab008cd278e4264120551712",
            ),
            (
                "graph/Gr.fst",
                "4f75f879f5c96b3a5983f8aa1b2df6e4c6f05a845d332d7f2cf410a64f095011",
            ),
            (
                "graph/HCLr.fst",
                "c0bd905b506cce18ee6a46d0a13d3c8a3310fc7b4a6b76dd99e924ed691cddf9",
            ),
            (
                "graph/disambig_tid.int",
                "af6cd4863c1951e2b0e61f687eac1cac03fc24993f839a9cefab643a83f3470e",
            ),
            (
                "graph/phones.txt",
                "a68f13d4d54a09c05326ec0610ceb2fee0ae59353546630926a44272b94581ea",
            ),
            (
                "graph/phones/word_boundary.int",
                "da199d9c991e0e84681ddbb34627b915b26302d50a8fdaa23c51e2bc3a50b5c3",
            ),
            (
                "graph/words.txt",
                "26f18f875e172b710740926eb1c2692c790a1fee68be5f314b1f8c99f9bf2fc6",
            ),
            (
                "ivector/final.dubm",
                "ebae597e7674342d09ae0d73222260e5fbf0e3d352a3135168d1ca44189029c0",
            ),
            (
                "ivector/final.ie",
                "71eb575f7d31721c09b1a82d58d8b5c233f73629129df864a30dba206bd25f66",
            ),
            (
                "ivector/final.mat",
                "4daa60ee31233f147fcc3b17a559bff5112ada7c14fbb20266e6748bc6ba9684",
            ),
            (
                "ivector/global_cmvn.stats",
                "5ce41441eaa105e0ab07e51ffb37a738a085a96aac3d9431a924de8dc7738ea7",
            ),
            (
                "ivector/online_cmvn.conf",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "ivector/splice.conf",
                "9f0c5f7c82d18eaf25d8bce470efa9f7741f88411fe428774bc0a9bb69a24756",
            ),
        ],
    },
];

/// The model of OpenAI in the format of whisper.cpp, under the MIT License.
const WHISPER: [Source; 1] = [Source {
    host: "huggingface.co",
    path: "/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.bin",
    size: 487_601_967,
    root: None,
    folder: "whisper",
    files: &[(
        "ggml-small.bin",
        "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    )],
}];

pub fn sources(engine: Engine) -> &'static [Source] {
    match engine {
        Engine::Light => &VOSK,
        Engine::Exact | Engine::ExactEnglish => &WHISPER,
    }
}

fn refuse(text: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

impl Source {
    fn place(&self, parts: &Path) -> PathBuf {
        parts.join(self.folder)
    }
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.files.iter().map(|f| f.0)
    }
    /// A quick look, without reading the files.
    pub fn present(&self, parts: &Path) -> bool {
        let at = self.place(parts);
        self.files.iter().all(|f| at.join(f.0).is_file())
    }
    /// Reads every file. Anything unexpected is an error.
    pub fn check(&self, parts: &Path) -> io::Result<()> {
        self.check_in(&self.place(parts))
    }
    fn check_in(&self, folder: &Path) -> io::Result<()> {
        for (name, expected) in self.files {
            let mut hash = Sha256::new();
            let mut file = fs::File::open(folder.join(name))
                .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
            io::copy(&mut file, &mut hash)?;
            if format!("{:x}", hash.finalize()) != *expected {
                return Err(refuse(format!("{name} is not the expected file")));
            }
        }
        Ok(())
    }
    /// Uses a file that is on this PC already, without a second copy of it where possible.
    pub fn adopt(&self, file: &Path, parts: &Path) -> io::Result<()> {
        let new = self.new_place(parts)?;
        for (name, _) in self.files {
            let to = new.join(name);
            fs::hard_link(file, &to).or_else(|_| fs::copy(file, &to).map(drop))?;
        }
        self.settle(&new, parts)
    }
    pub fn whole(&self) -> bool {
        self.root.is_none()
    }
    fn new_place(&self, parts: &Path) -> io::Result<PathBuf> {
        let new = parts.join(format!("{}.new", self.folder));
        clear(&new)?;
        fs::create_dir_all(&new)?;
        Ok(new)
    }
    fn settle(&self, new: &Path, parts: &Path) -> io::Result<()> {
        if let Err(e) = self.check_in(new) {
            let _ = clear(new);
            return Err(e);
        }
        let place = self.place(parts);
        clear(&place)?;
        fs::rename(new, &place)
    }
    /// Takes only the listed files out of the archive. They appear at their place all at once.
    pub fn unpack(&self, archive: impl io::Read + io::Seek, parts: &Path) -> io::Result<()> {
        let mut archive = zip::ZipArchive::new(archive).map_err(io::Error::other)?;
        let new = self.new_place(parts)?;
        let root = self.root.unwrap_or_default();
        for (name, _) in self.files {
            let mut from = archive
                .by_name(&format!("{root}{name}"))
                .map_err(|e| refuse(format!("{name}: {e}")))?;
            let to = new.join(name);
            fs::create_dir_all(to.parent().unwrap_or(&new))?;
            io::copy(&mut from, &mut fs::File::create(to)?)?;
        }
        self.settle(&new, parts)
    }
}
fn clear(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether nothing has to be fetched. The files are checked when they are used.
pub fn present(engine: Engine, parts: &Path) -> bool {
    sources(engine).iter().all(|s| s.present(parts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    fn archive(files: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(*name, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap()
    }
    #[test]
    fn only_the_expected_files_are_kept_and_only_all_of_them() {
        let source = Source {
            host: "",
            path: "",
            size: 0,
            root: Some("pack/"),
            folder: "x",
            files: &[("a", HELLO), ("in/b", HELLO)],
        };
        let parts = std::env::temp_dir().join(format!("undenoise-parts-{}", std::process::id()));
        clear(&parts).unwrap();
        for bad in [
            vec![("pack/a", "hello")],
            vec![("pack/a", "hello"), ("pack/in/b", "other")],
        ] {
            assert!(source.unpack(archive(&bad), &parts).is_err());
            assert!(!source.present(&parts));
        }
        let more = [
            ("pack/a", "hello"),
            ("pack/in/b", "hello"),
            ("pack/c", "not asked for"),
            ("../d", "outside"),
        ];
        source.unpack(archive(&more), &parts).unwrap();
        assert!(source.present(&parts) && source.check(&parts).is_ok());
        assert!(!parts.join("x/c").exists() && !parts.join("x.new").exists());
        fs::write(parts.join("x/a"), "changed").unwrap();
        assert!(source.present(&parts) && source.check(&parts).is_err());
        // Fetching again repairs it.
        source.unpack(archive(&more), &parts).unwrap();
        assert!(source.check(&parts).is_ok());
        // One file from elsewhere on this PC.
        let single = Source {
            root: None,
            files: &[("a", HELLO)],
            ..source
        };
        let other = parts.join("other");
        fs::write(&other, "not it").unwrap();
        assert!(single.adopt(&other, &parts).is_err());
        assert!(single.present(&parts) && single.check(&parts).is_ok());
        fs::write(&other, "hello").unwrap();
        single.adopt(&other, &parts).unwrap();
        assert!(single.check(&parts).is_ok() && !parts.join("x/in").exists());
        fs::remove_dir_all(parts).unwrap();
    }
}
