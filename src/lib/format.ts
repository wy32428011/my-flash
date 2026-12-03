const UNITS = ["B", "KB", "MB", "GB", "TB"];

export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "-";
  let i = 0;
  let v = n;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i++;
  }
  const digits = i === 0 ? 0 : v >= 100 ? 0 : v >= 10 ? 1 : 2;
  return `${v.toFixed(digits)} ${UNITS[i]}`;
}

export function formatSpeed(bps: number): string {
  return bps > 0 ? `${formatBytes(bps)}/s` : "-";
}

export function formatEta(remaining: number, speed: number): string {
  if (speed <= 0 || remaining <= 0) return "-";
  const s = Math.ceil(remaining / speed);
  if (s < 60) return `${s} 秒`;
  if (s < 3600) return `${Math.floor(s / 60)} 分 ${s % 60} 秒`;
  if (s < 86400) return `${Math.floor(s / 3600)} 小时 ${Math.floor((s % 3600) / 60)} 分`;
  return `${Math.floor(s / 86400)} 天`;
}

export function percent(downloaded: number, size: number | null): number {
  if (!size) return 0;
  return Math.min(100, (downloaded / size) * 100);
}

export interface ParsedLinks {
  /** http/https 以及非磁力的 thunder 链接,交给后端 add_tasks */
  http: string[];
  /** magnet 链接(含 thunder 解出的磁力链接),走 BT 解析流程 */
  bt: string[];
}

const HTTP_RE = /^https?:\/\/\S+$/i;
const THUNDER_RE = /^thunder:\/\/\S+$/i;
const MAGNET_RE = /^magnet:\?(?:\S*?&)?xt=urn:btih:([0-9a-f]{40}|[a-z2-7]{32})(?:&|$)/i;

/** 提取 magnet 链接中的 btih(小写);非 magnet 返回 null。 */
export function magnetHash(link: string): string | null {
  const m = MAGNET_RE.exec(link.trim());
  return m ? m[1].toLowerCase() : null;
}

/** 解码 `thunder://base64(AA<真实链接>ZZ)`,失败返回 null。 */
export function decodeThunder(raw: string): string | null {
  const s = raw.trim();
  if (!/^thunder:\/\//i.test(s)) return null;
  let body = s.slice("thunder://".length).replace(/\/+$/, "");
  if (!body) return null;
  try {
    body = decodeURIComponent(body);
  } catch {
    return null;
  }
  const std = body.replace(/-/g, "+").replace(/_/g, "/").replace(/=+$/, "");
  if (!std || std.length % 4 === 1) return null;
  const padded = std + "=".repeat((4 - (std.length % 4)) % 4);
  try {
    const bin = atob(padded);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    if (!text.startsWith("AA") || !text.endsWith("ZZ")) return null;
    const inner = text.slice(2, -2).trim();
    return inner || null;
  } catch {
    return null;
  }
}

/** 若链接是磁力链接(或解码后为磁力链接的 thunder:// 链接),返回磁力 URI,否则返回 null。 */
export function resolveMagnet(link: string): string | null {
  const t = link.trim();
  if (magnetHash(t)) return t;
  if (THUNDER_RE.test(t)) {
    const decoded = decodeThunder(t);
    if (decoded && magnetHash(decoded)) return decoded;
  }
  return null;
}

/** 从多行文本中提取下载链接(空白分隔),按类型分组,去重保序。 */
export function parseLinks(text: string): ParsedLinks {
  const http = new Set<string>();
  const bt: string[] = [];
  const hashes = new Set<string>();
  for (const part of text.split(/\s+/)) {
    const t = part.trim();
    if (!t) continue;
    const mag = resolveMagnet(t);
    if (mag) {
      const h = magnetHash(mag);
      if (h && !hashes.has(h)) {
        hashes.add(h);
        bt.push(mag);
      }
      continue;
    }
    if (HTTP_RE.test(t) || THUNDER_RE.test(t)) {
      http.add(t);
    }
  }
  return { http: [...http], bt };
}

/** 路径是否为 .torrent 文件(不区分大小写)。 */
export function isTorrentPath(path: string): boolean {
  return /\.torrent$/i.test(path.trim());
}

/** 取路径最后一段(兼容 / 与 \\)。 */
export function baseName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}
