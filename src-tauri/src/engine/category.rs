//! 文件与任务分类及安全归档子目录映射。

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Video,
    Audio,
    Archive,
    Program,
    Document,
    Model,
    Image,
    #[default]
    Other,
}

impl Category {
    pub fn as_str(&self) -> &'static str {
        match self {
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Archive => "archive",
            Category::Program => "program",
            Category::Document => "document",
            Category::Model => "model",
            Category::Image => "image",
            Category::Other => "other",
        }
    }

    pub fn subdir_name(&self) -> &'static str {
        match self {
            Category::Video => "视频",
            Category::Audio => "音频",
            Category::Archive => "压缩包",
            Category::Program => "程序",
            Category::Document => "文档",
            Category::Model => "AI模型",
            Category::Image => "图片",
            Category::Other => "其他",
        }
    }

    pub fn parse_str(s: &str) -> Category {
        match s.trim().to_ascii_lowercase().as_str() {
            "video" => Category::Video,
            "audio" => Category::Audio,
            "archive" => Category::Archive,
            "program" => Category::Program,
            "document" => Category::Document,
            "model" => Category::Model,
            "image" => Category::Image,
            _ => Category::Other,
        }
    }
}

/// 根据文件名扩展名归类。`.iso` 归入 `Program`，普通 `.bin` 不误标为 `Model`。
pub fn classify(file_name: &str) -> Category {
    let ext = Path::new(file_name.trim())
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let Some(ext) = ext else {
        return Category::Other;
    };
    match ext.as_str() {
        "gguf" | "safetensors" | "onnx" | "pt" | "pth" | "ckpt" | "ggml" => Category::Model,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "flv" | "wmv" | "m4v" | "ts" | "m2ts" | "mpg"
        | "mpeg" | "rmvb" | "3gp" | "m3u8" | "mpd" => Category::Video,
        "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "wma" | "ape" | "alac" => {
            Category::Audio
        }
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst"
        | "lz4" | "cab" => Category::Archive,
        "exe" | "msi" | "dmg" | "pkg" | "deb" | "rpm" | "appimage" | "apk" | "ipa" | "iso"
        | "img" | "msix" | "run" | "bat" | "sh" => Category::Program,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv"
        | "epub" | "mobi" | "azw3" | "rtf" | "odt" | "ods" | "odp" | "json" | "xml" | "yaml"
        | "yml" => Category::Document,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "bmp" | "ico" | "tif" | "tiff"
        | "avif" | "heic" | "psd" | "raw" => Category::Image,
        _ => Category::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_extensions_accurately() {
        assert_eq!(classify("llama-3.Q4_K_M.gguf"), Category::Model);
        assert_eq!(classify("model.safetensors"), Category::Model);
        assert_eq!(classify("weights.onnx"), Category::Model);
        assert_eq!(classify("net.pt"), Category::Model);
        assert_eq!(classify("net.pth"), Category::Model);
        assert_eq!(classify("sd.ckpt"), Category::Model);
        assert_eq!(classify("old.ggml"), Category::Model);

        // 普通 .bin 不误标为 Model，.iso 归入 Program
        assert_eq!(classify("firmware.bin"), Category::Other);
        assert_eq!(classify("ubuntu-24.04.iso"), Category::Program);
        assert_eq!(classify("installer.EXE"), Category::Program);
        assert_eq!(classify("app.AppImage"), Category::Program);

        assert_eq!(classify("movie.MP4"), Category::Video);
        assert_eq!(classify("stream.m3u8"), Category::Video);
        assert_eq!(classify("manifest.mpd"), Category::Video);
        assert_eq!(classify("song.flac"), Category::Audio);
        assert_eq!(classify("backup.tar.gz"), Category::Archive);
        assert_eq!(classify("archive.7z"), Category::Archive);
        assert_eq!(classify("report.pdf"), Category::Document);
        assert_eq!(classify("cover.webp"), Category::Image);
        assert_eq!(classify("README"), Category::Other);
    }

    #[test]
    fn round_trips_strings_and_subdirs() {
        let all = [
            (Category::Video, "video", "视频"),
            (Category::Audio, "audio", "音频"),
            (Category::Archive, "archive", "压缩包"),
            (Category::Program, "program", "程序"),
            (Category::Document, "document", "文档"),
            (Category::Model, "model", "AI模型"),
            (Category::Image, "image", "图片"),
            (Category::Other, "other", "其他"),
        ];
        for (cat, key, subdir) in all {
            assert_eq!(cat.as_str(), key);
            assert_eq!(cat.subdir_name(), subdir);
            assert_eq!(Category::parse_str(key), cat);
            assert_eq!(Category::parse_str(&key.to_ascii_uppercase()), cat);
            assert_eq!(serde_json::to_string(&cat).unwrap(), format!("\"{key}\""));
        }
        assert_eq!(Category::parse_str("unknown"), Category::Other);
    }
}
