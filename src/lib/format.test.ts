import { describe, expect, it } from "vitest";
import {
  baseName,
  categoryLabel,
  classifyLinks,
  decodeThunder,
  formatBytes,
  formatDuration,
  formatEta,
  formatSpeed,
  isHuggingFaceUrl,
  isStreamUrl,
  isTorrentPath,
  isVideoPageUrl,
  magnetHash,
  normalizeHfUrl,
  parseLinks,
  percent,
  resolveMagnet,
} from "./format";

const mkThunder = (inner: string) => `thunder://${btoa(`AA${inner}ZZ`)}`;

describe("format", () => {
  it("formats bytes", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1536)).toBe("1.50 KB");
    expect(formatBytes(10 * 1024 * 1024)).toBe("10.0 MB");
    expect(formatBytes(-1)).toBe("-");
  });
  it("formats speed and eta", () => {
    expect(formatSpeed(0)).toBe("-");
    expect(formatSpeed(2048)).toBe("2.00 KB/s");
    expect(formatEta(100, 10)).toBe("10 秒");
    expect(formatEta(6000, 10)).toBe("10 分 0 秒");
    expect(formatEta(100, 0)).toBe("-");
  });
  it("formats durations safely", () => {
    expect(formatDuration(null)).toBe("-");
    expect(formatDuration(-5)).toBe("-");
    expect(formatDuration(Number.NaN)).toBe("-");
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(9.8)).toBe("0:09");
    expect(formatDuration(75)).toBe("1:15");
    expect(formatDuration(600)).toBe("10:00");
    expect(formatDuration(3661)).toBe("1:01:01");
  });
  it("computes percent safely", () => {
    expect(percent(50, 200)).toBe(25);
    expect(percent(5, null)).toBe(0);
    expect(percent(500, 200)).toBe(100);
  });
  it("returns category labels", () => {
    expect(categoryLabel("all")).toBe("全部");
    expect(categoryLabel("video")).toBe("视频");
    expect(categoryLabel("audio")).toBe("音频");
    expect(categoryLabel("archive")).toBe("压缩包");
    expect(categoryLabel("program")).toBe("程序");
    expect(categoryLabel("document")).toBe("文档");
    expect(categoryLabel("model")).toBe("AI 模型");
    expect(categoryLabel("image")).toBe("图片");
    expect(categoryLabel("other")).toBe("其他");
  });
  it("parses and dedupes links", () => {
    const text = "http://a.com/x.zip\n  https://b.com/y  \nftp://no\nhttp://a.com/x.zip junk";
    expect(parseLinks(text)).toEqual({ http: ["http://a.com/x.zip", "https://b.com/y"], bt: [] });
  });
  it("classifies http, thunder and magnet links", () => {
    const hex = "0123456789ABCDEF0123456789abcdef01234567";
    const b32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    const text = [
      "https://a.com/x.zip",
      "thunder://QUFodHRwOi8vYS5jb20veC56aXBaWg==",
      `magnet:?xt=urn:btih:${hex}&dn=foo`,
      `magnet:?dn=bar&xt=urn:btih:${b32}`,
      `magnet:?xt=urn:btih:${hex.toLowerCase()}&tr=udp://t`, // 同一 hash 去重
      "magnet:?xt=urn:btih:123", // hash 长度非法
      "magnet:?xt=urn:sha1:0123456789abcdef0123456789abcdef01234567",
      "file:///C:/x.torrent",
      "ftp://a.com/y",
      "thunder://",
    ].join("\n");
    expect(parseLinks(text)).toEqual({
      http: ["https://a.com/x.zip", "thunder://QUFodHRwOi8vYS5jb20veC56aXBaWg=="],
      bt: [`magnet:?xt=urn:btih:${hex}&dn=foo`, `magnet:?dn=bar&xt=urn:btih:${b32}`],
    });
  });
  it("decodes percent-encoded thunder links and routes thunder-magnet to bt", () => {
    const hex = "0123456789abcdef0123456789abcdef01234567";
    const magnet = `magnet:?xt=urn:btih:${hex}&dn=movie`;
    const thMagnet = mkThunder(magnet);
    const thMagnetPct = "thunder://" + encodeURIComponent(thMagnet.slice("thunder://".length));
    const thHttpPct = "thunder://" + encodeURIComponent(mkThunder("https://a.com/x.zip").slice("thunder://".length));

    expect(decodeThunder(thMagnet)).toBe(magnet);
    expect(decodeThunder(thMagnetPct)).toBe(magnet);
    expect(decodeThunder("thunder://not_valid_base64!!!")).toBeNull();
    expect(decodeThunder(`thunder://${btoa("no-markers")}`)).toBeNull();
    expect(resolveMagnet(thMagnet)).toBe(magnet);
    expect(resolveMagnet(thMagnetPct)).toBe(magnet);
    expect(resolveMagnet(thHttpPct)).toBeNull();

    expect(parseLinks([thHttpPct, thMagnetPct, magnet].join("\n"))).toEqual({
      http: [thHttpPct],
      bt: [magnet],
    });
  });
  it("detects and normalizes HuggingFace URLs", () => {
    expect(isHuggingFaceUrl("https://huggingface.co/org/repo/blob/main/model.gguf")).toBe(true);
    expect(isHuggingFaceUrl("https://hf.co/org/repo/resolve/main/a.bin")).toBe(true);
    expect(isHuggingFaceUrl("https://hf-mirror.com/org/repo/blob/main/a.safetensors")).toBe(true);
    expect(isHuggingFaceUrl("https://cdn.huggingface.co/file")).toBe(true);
    expect(isHuggingFaceUrl("https://evil-huggingface.co/org/repo")).toBe(false);
    expect(isHuggingFaceUrl("file:///huggingface.co/a")).toBe(false);
    expect(isHuggingFaceUrl("not a url")).toBe(false);

    expect(normalizeHfUrl("https://huggingface.co/org/repo/blob/main/model.gguf?download=1#f")).toBe(
      "https://huggingface.co/org/repo/resolve/main/model.gguf?download=1#f",
    );
    expect(normalizeHfUrl("https://huggingface.co/datasets/org/ds/blob/main/data.parquet")).toBe(
      "https://huggingface.co/datasets/org/ds/resolve/main/data.parquet",
    );
    expect(normalizeHfUrl("https://huggingface.co/gpt2/blob/main/config.json")).toBe(
      "https://huggingface.co/gpt2/resolve/main/config.json",
    );
    expect(normalizeHfUrl("https://huggingface.co/org/repo/resolve/main/blob/file.bin")).toBe(
      "https://huggingface.co/org/repo/resolve/main/blob/file.bin",
    );
    expect(normalizeHfUrl("https://example.com/org/repo/blob/main/a.bin")).toBe(
      "https://example.com/org/repo/blob/main/a.bin",
    );
  });
  it("detects stream and video page URLs", () => {
    expect(isStreamUrl("https://cdn.example.com/live/master.M3U8?token=abc#frag")).toBe(true);
    expect(isStreamUrl("http://cdn.example.com/video/manifest.mpd")).toBe(true);
    expect(isStreamUrl("https://cdn.example.com/master.m3u8.txt")).toBe(false);
    expect(isStreamUrl("file:///tmp/master.m3u8")).toBe(false);
    expect(isStreamUrl("https://v.redd.it/abc/HLSPlaylist.m3u8")).toBe(true);

    expect(isVideoPageUrl("https://www.youtube.com/watch?v=dQw4w9WgXcQ")).toBe(true);
    expect(isVideoPageUrl("https://youtu.be/dQw4w9WgXcQ")).toBe(true);
    expect(isVideoPageUrl("https://www.bilibili.com/video/BV1xx411c7mD")).toBe(true);
    expect(isVideoPageUrl("https://b23.tv/abc123")).toBe(true);
    expect(isVideoPageUrl("https://x.com/user/status/123")).toBe(true);
    expect(isVideoPageUrl("https://twitter.com/user/status/123")).toBe(true);
    expect(isVideoPageUrl("https://www.tiktok.com/@u/video/123")).toBe(true);
    expect(isVideoPageUrl("https://www.reddit.com/r/rust/comments/1/demo")).toBe(true);
    expect(isVideoPageUrl("https://vimeo.com/123456")).toBe(true);
    expect(isVideoPageUrl("https://www.twitch.tv/videos/123456")).toBe(true);
    expect(isVideoPageUrl("https://vimeo.com/123/master.m3u8")).toBe(false);
    expect(isVideoPageUrl("https://fake-youtube.com/watch?v=1")).toBe(false);
    expect(isVideoPageUrl("ftp://youtube.com/watch?v=1")).toBe(false);
  });
  it("classifies mixed links into http, bt, stream, and video groups", () => {
    const hex = "0123456789abcdef0123456789abcdef01234567";
    const magnet = `magnet:?xt=urn:btih:${hex}&dn=iso`;
    const thHttp = mkThunder("https://a.com/file.zip");
    const thMag = mkThunder(magnet);
    const text = [
      "https://a.com/archive.zip",
      "https://a.com/archive.zip",
      thHttp,
      "https://cdn.example.com/hls/master.m3u8?exp=99",
      "https://cdn.example.com/dash/video.mpd",
      "https://cdn.example.com/dash/video.mpd",
      "https://v.redd.it/xyz/HLSPlaylist.m3u8",
      "https://www.youtube.com/watch?v=123",
      "https://www.bilibili.com/video/BV1abc",
      "https://www.youtube.com/watch?v=123",
      magnet,
      thMag,
      "file:///etc/passwd",
      "not-a-link",
    ].join("\n");
    expect(classifyLinks(text)).toEqual({
      http: ["https://a.com/archive.zip", thHttp],
      bt: [magnet],
      stream: [
        "https://cdn.example.com/hls/master.m3u8?exp=99",
        "https://cdn.example.com/dash/video.mpd",
        "https://v.redd.it/xyz/HLSPlaylist.m3u8",
      ],
      video: ["https://www.youtube.com/watch?v=123", "https://www.bilibili.com/video/BV1abc"],
    });
  });
  it("extracts magnet hash", () => {
    expect(magnetHash("magnet:?xt=urn:btih:0123456789ABCDEF0123456789abcdef01234567")).toBe(
      "0123456789abcdef0123456789abcdef01234567",
    );
    expect(magnetHash("http://a.com")).toBeNull();
  });
  it("detects torrent paths", () => {
    expect(isTorrentPath("C:\\dl\\a.TORRENT")).toBe(true);
    expect(isTorrentPath("C:/dl/a.torrent.txt")).toBe(false);
    expect(baseName("C:\\dl\\a.torrent")).toBe("a.torrent");
    expect(baseName("/home/u/b.torrent")).toBe("b.torrent");
  });
});
