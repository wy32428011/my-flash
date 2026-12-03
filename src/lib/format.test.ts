import { describe, expect, it } from "vitest";
import { baseName, decodeThunder, formatBytes, formatEta, formatSpeed, isTorrentPath, magnetHash, parseLinks, percent, resolveMagnet } from "./format";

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
  it("computes percent safely", () => {
    expect(percent(50, 200)).toBe(25);
    expect(percent(5, null)).toBe(0);
    expect(percent(500, 200)).toBe(100);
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
