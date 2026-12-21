import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Eye,
  EyeOff,
  FileUp,
  Film,
  FolderOpen,
  Loader2,
  Lock,
  Radio,
  RotateCcw,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import {
  api,
  errorText,
  type HttpHeaders,
  type Probe,
  type Task,
  type TorrentInfo,
} from "../../lib/api";
import {
  baseName,
  categoryLabel,
  classifyLinks,
  formatBytes,
  isHuggingFaceUrl,
  isStreamUrl,
  isVideoPageUrl,
  magnetHash,
  normalizeHfUrl,
  resolveMagnet,
} from "../../lib/format";
import { useTasks } from "../../stores/tasks";
import { toast } from "../../components/toast";
import { TorrentCard, type BtItem } from "./torrent-card";
import { StreamCard, type StreamItem } from "./stream-card";
import { MediaCard, type MediaItem } from "./media-card";

const fieldStyle = {
  background: "var(--bg)",
  border: "1px solid var(--line)",
  color: "var(--text)",
} as const;

const CONN_PRESETS = [8, 16, 32, 64] as const;
const PROBE_DEBOUNCE_MS = 350;
const SHA256_RE = /^[0-9a-f]{64}$/i;

const fileKey = (path: string) => `f:${path.replace(/\\/g, "/").toLowerCase()}`;
const magnetKey = (hash: string) => `m:${hash}`;
const urlKey = (prefix: "s" | "v", url: string) => `${prefix}:${url.trim()}`;

interface HeaderDraft {
  referer: string;
  userAgent: string;
  cookie: string;
  authorization: string;
}

const EMPTY_HEADERS: HeaderDraft = {
  referer: "",
  userAgent: "",
  cookie: "",
  authorization: "",
};

type ProbeState =
  | { status: "idle"; data: null; error: null }
  | { status: "loading"; data: null; error: null }
  | { status: "ready"; data: Probe; error: null }
  | { status: "error"; data: null; error: string };

const IDLE_PROBE: ProbeState = { status: "idle", data: null, error: null };

function clampConns(n: number | undefined): number {
  if (typeof n !== "number" || !Number.isFinite(n)) return 16;
  return Math.min(64, Math.max(1, Math.round(n)));
}

function safeIndices(info: TorrentInfo): Set<number> {
  return new Set(info.files.filter((f) => f.safe).map((f) => f.index));
}

function buildHeaders(h: HeaderDraft): HttpHeaders | undefined {
  const out: HttpHeaders = {};
  if (h.referer.trim()) out.referer = h.referer.trim();
  if (h.userAgent.trim()) out.userAgent = h.userAgent.trim();
  if (h.cookie.trim()) out.cookie = h.cookie.trim();
  if (h.authorization.trim()) out.authorization = h.authorization.trim();
  return Object.keys(out).length > 0 ? out : undefined;
}

function extractSha256(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const cleaned = raw.trim().replace(/^W\//i, "").replace(/^"+|"+$/g, "").trim();
  return SHA256_RE.test(cleaned) ? cleaned.toLowerCase() : null;
}

function removeTokens(prev: string, shouldRemove: (token: string) => boolean): string {
  return prev
    .split(/\r?\n/)
    .map((line) =>
      line
        .split(/\s+/)
        .filter((t) => t && !shouldRemove(t))
        .join(" "),
    )
    .filter(Boolean)
    .join("\n");
}

function pickDefaultVariantId(variants: { id: string; bandwidth: number | null }[]): string {
  if (variants.length === 0) return "";
  let best = variants[0];
  for (let i = 1; i < variants.length; i++) {
    const cand = variants[i];
    if ((cand.bandwidth ?? -1) > (best.bandwidth ?? -1)) best = cand;
  }
  return best.id;
}

export function NewTaskDialog() {
  const isOpen = useTasks((s) => s.newTaskOpen);
  const prefillUrls = useTasks((s) => s.prefillUrls);
  const prefillTorrents = useTasks((s) => s.prefillTorrents);
  const prefillBridgeTask = useTasks((s) => s.prefillBridgeTask);
  const close = useTasks((s) => s.closeNewTask);
  const downloadDir = useTasks((s) => s.settings?.downloadDir);
  const defaultConns = useTasks((s) => s.settings?.connections);

  const advPanelId = useId();
  const [text, setText] = useState("");
  const textRef = useRef("");
  const [dir, setDir] = useState("");
  const [conns, setConns] = useState(16);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // BT / 流媒体 / 在线视频 来源列表
  const [btItems, setBtItems] = useState<BtItem[]>([]);
  const [streamItems, setStreamItems] = useState<StreamItem[]>([]);
  const [mediaItems, setMediaItems] = useState<MediaItem[]>([]);

  // 单 HTTP 链接自动探测
  const [probeState, setProbeState] = useState<ProbeState>(IDLE_PROBE);
  const [probeRetryTick, setProbeRetryTick] = useState(0);
  const [singleFileName, setSingleFileName] = useState("");
  const [probeShaFilled, setProbeShaFilled] = useState(false);

  // 高级选项(仅存内存,不落盘不记日志)
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [headers, setHeaders] = useState<HeaderDraft>(EMPTY_HEADERS);
  const [expectedSha256, setExpectedSha256] = useState("");
  const [showAuth, setShowAuth] = useState(false);

  const area = useRef<HTMLTextAreaElement>(null);
  const btItemsRef = useRef<BtItem[]>([]);
  const streamItemsRef = useRef<StreamItem[]>([]);
  const mediaItemsRef = useRef<MediaItem[]>([]);
  const headersRef = useRef<HeaderDraft>(EMPTY_HEADERS);
  const expectedSha256Ref = useRef("");
  const singleFileNameDirtyRef = useRef(false);
  const shaAutoFilledRef = useRef(false);
  const lastSingleUrlRef = useRef<string | null>(null);
  const pendingBridgeFileNameRef = useRef<{ url: string; fileName: string } | null>(null);

  // 每次打开/关闭递增,丢弃上一次弹窗遗留的异步解析结果
  const gen = useRef(0);
  const reqSeq = useRef(0);
  const probeSeq = useRef(0);
  const activeBtReqs = useRef(new Map<string, number>());
  const activeStreamReqs = useRef(new Map<string, number>());
  const activeMediaReqs = useRef(new Map<string, number>());

  const updateText = useCallback((fn: string | ((prev: string) => string)) => {
    setText((prev) => {
      const next = typeof fn === "function" ? fn(prev) : fn;
      textRef.current = next;
      return next;
    });
  }, []);

  const updateHeaders = useCallback((patch: Partial<HeaderDraft>) => {
    const next = { ...headersRef.current, ...patch };
    headersRef.current = next;
    setHeaders(next);
    return next;
  }, []);

  const resetHeaders = useCallback((next: HeaderDraft) => {
    headersRef.current = next;
    setHeaders(next);
  }, []);

  const updateExpectedSha256 = useCallback((val: string, autoFilled = false) => {
    expectedSha256Ref.current = val;
    shaAutoFilledRef.current = autoFilled;
    setExpectedSha256(val);
    if (!autoFilled) setProbeShaFilled(false);
  }, []);

  const updateBt = useCallback((fn: (prev: BtItem[]) => BtItem[]) => {
    btItemsRef.current = fn(btItemsRef.current);
    setBtItems(btItemsRef.current);
  }, []);
  const patchBt = useCallback(
    (key: string, p: Partial<BtItem>) =>
      updateBt((prev) => prev.map((it) => (it.key === key ? { ...it, ...p } : it))),
    [updateBt],
  );

  const updateStream = useCallback((fn: (prev: StreamItem[]) => StreamItem[]) => {
    streamItemsRef.current = fn(streamItemsRef.current);
    setStreamItems(streamItemsRef.current);
  }, []);
  const patchStream = useCallback(
    (key: string, p: Partial<StreamItem>) =>
      updateStream((prev) => prev.map((it) => (it.key === key ? { ...it, ...p } : it))),
    [updateStream],
  );

  const updateMedia = useCallback((fn: (prev: MediaItem[]) => MediaItem[]) => {
    mediaItemsRef.current = fn(mediaItemsRef.current);
    setMediaItems(mediaItemsRef.current);
  }, []);
  const patchMedia = useCallback(
    (key: string, p: Partial<MediaItem>) =>
      updateMedia((prev) => prev.map((it) => (it.key === key ? { ...it, ...p } : it))),
    [updateMedia],
  );

  const inspectBt = useCallback(
    async (key: string) => {
      const item = btItemsRef.current.find((it) => it.key === key);
      if (!item || item.status === "loading") return;
      const g = gen.current;
      const reqId = ++reqSeq.current;
      activeBtReqs.current.set(key, reqId);
      patchBt(key, { status: "loading", error: null });
      try {
        const info = await api.inspectTorrent(item.source);
        if (
          g !== gen.current ||
          activeBtReqs.current.get(key) !== reqId ||
          !btItemsRef.current.some((it) => it.key === key)
        ) {
          return;
        }
        const dup = btItemsRef.current.find((it) => it.key !== key && it.info?.infoHash === info.infoHash);
        if (dup) {
          patchBt(key, { status: "error", error: `与「${dup.label}」是同一个种子` });
        } else if (info.files.some((f) => !f.safe)) {
          // 后端(librqbit)会为种子内每个文件建盘,含不安全路径的种子整体拒绝
          const n = info.files.filter((f) => !f.safe).length;
          patchBt(key, {
            status: "error",
            label: info.name,
            error: `种子包含 ${n} 个不安全的文件路径,无法添加`,
          });
        } else {
          patchBt(key, {
            status: "ready",
            info,
            label: info.name,
            selected: safeIndices(info),
            error: null,
          });
        }
      } catch (e) {
        if (g === gen.current && activeBtReqs.current.get(key) === reqId) {
          patchBt(key, { status: "error", error: errorText(e) });
        }
      }
    },
    [patchBt],
  );

  const inspectStream = useCallback(
    async (key: string, headerOverride?: HttpHeaders) => {
      const item = streamItemsRef.current.find((it) => it.key === key);
      if (!item || item.status === "loading") return;
      const g = gen.current;
      const reqId = ++reqSeq.current;
      activeStreamReqs.current.set(key, reqId);
      patchStream(key, { status: "loading", error: null });
      try {
        const hdrs = headerOverride ?? buildHeaders(headersRef.current);
        const info = await api.inspectStream(item.url, hdrs);
        if (
          g !== gen.current ||
          activeStreamReqs.current.get(key) !== reqId ||
          !streamItemsRef.current.some((it) => it.key === key)
        ) {
          return;
        }
        const current = streamItemsRef.current.find((it) => it.key === key);
        const keepVariant =
          current && info.variants.some((v) => v.id === current.selectedVariantId)
            ? current.selectedVariantId
            : pickDefaultVariantId(info.variants);
        patchStream(key, {
          status: "ready",
          info,
          label: info.title || item.label,
          selectedVariantId: keepVariant,
          fileName: current?.fileName.trim() ? current.fileName : info.title.trim(),
          error: null,
        });
      } catch (e) {
        if (g === gen.current && activeStreamReqs.current.get(key) === reqId) {
          patchStream(key, { status: "error", error: errorText(e) });
        }
      }
    },
    [patchStream],
  );

  const inspectMedia = useCallback(
    async (key: string, headerOverride?: HttpHeaders) => {
      const item = mediaItemsRef.current.find((it) => it.key === key);
      if (!item || item.status === "loading") return;
      const g = gen.current;
      const reqId = ++reqSeq.current;
      activeMediaReqs.current.set(key, reqId);
      patchMedia(key, { status: "loading", error: null });
      try {
        const hdrs = headerOverride ?? buildHeaders(headersRef.current);
        const info = await api.inspectMedia(item.url, hdrs);
        if (
          g !== gen.current ||
          activeMediaReqs.current.get(key) !== reqId ||
          !mediaItemsRef.current.some((it) => it.key === key)
        ) {
          return;
        }
        const current = mediaItemsRef.current.find((it) => it.key === key);
        const defaultFmt =
          info.formats.find((f) => !f.audioOnly)?.formatId ?? info.formats[0]?.formatId ?? "";
        const keepFmt =
          current && info.formats.some((f) => f.formatId === current.selectedFormatId)
            ? current.selectedFormatId
            : defaultFmt;
        patchMedia(key, {
          status: "ready",
          info,
          label: info.title || item.label,
          selectedFormatId: keepFmt,
          fileName: current?.fileName.trim() ? current.fileName : info.title.trim(),
          error: null,
        });
      } catch (e) {
        if (g === gen.current && activeMediaReqs.current.get(key) === reqId) {
          patchMedia(key, { status: "error", error: errorText(e) });
        }
      }
    },
    [patchMedia],
  );

  /** 追加种子文件;本地文件解析很快,添加后立即解析。 */
  const addFiles = useCallback(
    (paths: string[]) => {
      const existing = new Set(btItemsRef.current.map((it) => it.key));
      const fresh: BtItem[] = [];
      for (const path of paths) {
        const key = fileKey(path);
        if (existing.has(key)) continue;
        existing.add(key);
        fresh.push({
          key,
          source: { type: "file", path },
          label: baseName(path),
          status: "pending",
          info: null,
          selected: new Set(),
          error: null,
        });
      }
      if (fresh.length === 0) return;
      updateBt((prev) => [...prev, ...fresh]);
      fresh.forEach((it) => void inspectBt(it.key));
    },
    [updateBt, inspectBt],
  );

  const enqueueStreamUrls = useCallback(
    (urls: string[], initialFileName?: string, headerOverride?: HttpHeaders) => {
      const existing = new Set(streamItemsRef.current.map((it) => it.key));
      const fresh: StreamItem[] = [];
      const toInspect: string[] = [];
      for (const raw of urls) {
        const url = raw.trim();
        if (!url) continue;
        const key = urlKey("s", url);
        if (existing.has(key)) {
          toInspect.push(key);
          continue;
        }
        existing.add(key);
        fresh.push({
          key,
          url,
          label: initialFileName?.trim() || url,
          status: "pending",
          info: null,
          selectedVariantId: "",
          fileName: initialFileName?.trim() || "",
          error: null,
        });
        toInspect.push(key);
      }
      if (fresh.length > 0) updateStream((prev) => [...prev, ...fresh]);
      toInspect.forEach((k) => void inspectStream(k, headerOverride));
    },
    [updateStream, inspectStream],
  );

  const enqueueMediaUrls = useCallback(
    (urls: string[], initialFileName?: string, headerOverride?: HttpHeaders) => {
      const existing = new Set(mediaItemsRef.current.map((it) => it.key));
      const fresh: MediaItem[] = [];
      const toInspect: string[] = [];
      for (const raw of urls) {
        const url = raw.trim();
        if (!url) continue;
        const key = urlKey("v", url);
        if (existing.has(key)) {
          toInspect.push(key);
          continue;
        }
        existing.add(key);
        fresh.push({
          key,
          url,
          label: initialFileName?.trim() || url,
          status: "pending",
          info: null,
          selectedFormatId: "",
          fileName: initialFileName?.trim() || "",
          error: null,
        });
        toInspect.push(key);
      }
      if (fresh.length > 0) updateMedia((prev) => [...prev, ...fresh]);
      toInspect.forEach((k) => void inspectMedia(k, headerOverride));
    },
    [updateMedia, inspectMedia],
  );

  // 打开/关闭时重置
  useEffect(() => {
    gen.current++;
    probeSeq.current++;
    activeBtReqs.current.clear();
    activeStreamReqs.current.clear();
    activeMediaReqs.current.clear();
    if (!isOpen) return;
    updateBt(() => []);
    updateStream(() => []);
    updateMedia(() => []);
    updateText("");
    resetHeaders(EMPTY_HEADERS);
    updateExpectedSha256("", false);
    setAdvancedOpen(false);
    setShowAuth(false);
    setProbeState(IDLE_PROBE);
    setSingleFileName("");
    singleFileNameDirtyRef.current = false;
    lastSingleUrlRef.current = null;
    pendingBridgeFileNameRef.current = null;
    setError("");
    setBusy(false);
    setTimeout(() => area.current?.focus(), 0);
  }, [isOpen, updateBt, updateStream, updateMedia, updateText, resetHeaders, updateExpectedSha256]);

  // 剪贴板 / 单实例事件预填的链接(弹窗已打开时追加,不覆盖已填内容)
  useEffect(() => {
    if (!isOpen || prefillUrls.length === 0) return;
    const incoming = useTasks.getState().takePrefillUrls();
    if (incoming.length === 0) return;
    updateText((prev) => {
      const lines = prev
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter(Boolean);
      const seen = new Set(lines);
      for (const u of incoming) {
        if (!seen.has(u)) {
          seen.add(u);
          lines.push(u);
        }
      }
      return lines.join("\n");
    });
  }, [isOpen, prefillUrls, updateText]);

  useEffect(() => {
    if (!isOpen) return;
    setDir(downloadDir ?? "");
    setConns(clampConns(defaultConns));
  }, [isOpen, downloadDir, defaultConns]);

  // 拖拽 / torrent-file 事件预填的种子(弹窗已打开时追加)
  useEffect(() => {
    if (!isOpen || prefillTorrents.length === 0) return;
    addFiles(useTasks.getState().takePrefillTorrents());
  }, [isOpen, prefillTorrents, addFiles]);

  // 浏览器扩展桥接事件预填(URL / 请求头 / 自动触发解析)
  useEffect(() => {
    if (!isOpen || !prefillBridgeTask) return;
    const ev = useTasks.getState().takePrefillBridgeTask();
    if (!ev) return;

    const patch: Partial<HeaderDraft> = {};
    let hasHeader = false;
    if (ev.referer?.trim()) {
      patch.referer = ev.referer.trim();
      hasHeader = true;
    }
    if (ev.userAgent?.trim()) {
      patch.userAgent = ev.userAgent.trim();
      hasHeader = true;
    }
    if (ev.cookie?.trim()) {
      patch.cookie = ev.cookie.trim();
      hasHeader = true;
    }
    const mergedDraft = hasHeader ? updateHeaders(patch) : headersRef.current;
    if (hasHeader) setAdvancedOpen(true);
    const hdrs = buildHeaders(mergedDraft);

    const url = ev.url.trim();
    if (!url) return;
    const mode = ev.mode ?? "auto";

    if (mode === "stream" || (mode === "auto" && isStreamUrl(url))) {
      enqueueStreamUrls([url], ev.fileName, hdrs);
      return;
    }
    if (mode === "video" || (mode === "auto" && isVideoPageUrl(url))) {
      enqueueMediaUrls([url], ev.fileName, hdrs);
      return;
    }
    const mag = resolveMagnet(url);
    if (mag) {
      const hash = magnetHash(mag);
      if (hash) {
        const key = magnetKey(hash);
        if (!btItemsRef.current.some((it) => it.key === key)) {
          updateBt((prev) => [
            ...prev,
            {
              key,
              source: { type: "magnet", uri: mag },
              label: ev.fileName?.trim() || mag,
              status: "pending",
              info: null,
              selected: new Set(),
              error: null,
            },
          ]);
        }
        void inspectBt(key);
      }
      return;
    }

    if (ev.fileName?.trim() && !textRef.current.trim()) {
      pendingBridgeFileNameRef.current = { url, fileName: ev.fileName.trim() };
    }
    updateText((prev) => {
      const lines = prev
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter(Boolean);
      if (!lines.includes(url)) lines.push(url);
      return lines.join("\n");
    });
  }, [
    isOpen,
    prefillBridgeTask,
    updateHeaders,
    enqueueStreamUrls,
    enqueueMediaUrls,
    updateBt,
    inspectBt,
    updateText,
  ]);

  // 键盘 Escape 关闭弹窗
  useEffect(() => {
    if (!isOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) close();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isOpen, busy, close]);

  const links = useMemo(() => classifyLinks(text), [text]);
  const singleHttpUrl = useMemo(() => {
    if (links.http.length !== 1) return null;
    return /^https?:\/\//i.test(links.http[0]) ? links.http[0] : null;
  }, [links.http]);
  const normalizedSingleUrl = useMemo(
    () => (singleHttpUrl ? normalizeHfUrl(singleHttpUrl) : null),
    [singleHttpUrl],
  );
  const headersKey = useMemo(() => {
    const h = buildHeaders(headers);
    return h ? JSON.stringify(h) : "";
  }, [headers]);

  // 单 HTTP 链接切换时重置预览文件名与自动预填的 SHA-256
  useEffect(() => {
    if (!isOpen) return;
    if (lastSingleUrlRef.current === singleHttpUrl) return;
    lastSingleUrlRef.current = singleHttpUrl;
    const pending = pendingBridgeFileNameRef.current;
    if (singleHttpUrl && pending && pending.url === singleHttpUrl) {
      pendingBridgeFileNameRef.current = null;
      singleFileNameDirtyRef.current = true;
      setSingleFileName(pending.fileName);
    } else {
      singleFileNameDirtyRef.current = false;
      setSingleFileName("");
    }
    setProbeState(IDLE_PROBE);
    if (shaAutoFilledRef.current) {
      updateExpectedSha256("", false);
    }
  }, [isOpen, singleHttpUrl, updateExpectedSha256]);

  // 防抖 350ms 自动探测单个 HTTP 链接
  useEffect(() => {
    if (!isOpen || !normalizedSingleUrl) {
      setProbeState(IDLE_PROBE);
      return;
    }
    const g = gen.current;
    const seq = ++probeSeq.current;
    const timer = window.setTimeout(() => {
      if (g !== gen.current || seq !== probeSeq.current) return;
      setProbeState({ status: "loading", data: null, error: null });
      const hdrs = buildHeaders(headersRef.current);
      void api
        .probeUrl(normalizedSingleUrl, hdrs)
        .then((data) => {
          if (g !== gen.current || seq !== probeSeq.current) return;
          setProbeState({ status: "ready", data, error: null });
          if (!singleFileNameDirtyRef.current && data.fileName) {
            setSingleFileName(data.fileName);
          }
          const linkedSha = extractSha256(data.linkedEtag);
          if (linkedSha && (!expectedSha256Ref.current.trim() || shaAutoFilledRef.current)) {
            expectedSha256Ref.current = linkedSha;
            shaAutoFilledRef.current = true;
            setExpectedSha256(linkedSha);
            setProbeShaFilled(true);
          }
        })
        .catch((e) => {
          if (g !== gen.current || seq !== probeSeq.current) return;
          setProbeState({ status: "error", data: null, error: errorText(e) });
        });
    }, PROBE_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      probeSeq.current++;
    };
  }, [isOpen, normalizedSingleUrl, headersKey, probeRetryTick]);

  // BT 回调
  const onBtToggle = useCallback(
    (key: string, index: number, checked: boolean) =>
      updateBt((prev) =>
        prev.map((it) => {
          if (it.key !== key) return it;
          const selected = new Set(it.selected);
          if (checked) selected.add(index);
          else selected.delete(index);
          return { ...it, selected, error: null };
        }),
      ),
    [updateBt],
  );
  const onBtAll = useCallback(
    (key: string, all: boolean) =>
      updateBt((prev) =>
        prev.map((it) =>
          it.key === key && it.info
            ? { ...it, selected: all ? safeIndices(it.info) : new Set<number>(), error: null }
            : it,
        ),
      ),
    [updateBt],
  );
  const onBtRemove = useCallback(
    (key: string) => {
      activeBtReqs.current.delete(key);
      updateBt((prev) => prev.filter((it) => it.key !== key));
    },
    [updateBt],
  );
  const onBtRetry = useCallback((key: string) => void inspectBt(key), [inspectBt]);

  // 流媒体回调
  const onStreamVariant = useCallback(
    (key: string, variantId: string) =>
      patchStream(key, { selectedVariantId: variantId, error: null }),
    [patchStream],
  );
  const onStreamFileName = useCallback(
    (key: string, fileName: string) => patchStream(key, { fileName }),
    [patchStream],
  );
  const onStreamRemove = useCallback(
    (key: string) => {
      activeStreamReqs.current.delete(key);
      updateStream((prev) => prev.filter((it) => it.key !== key));
    },
    [updateStream],
  );
  const onStreamRetry = useCallback((key: string) => void inspectStream(key), [inspectStream]);

  // 在线视频回调
  const onMediaFormat = useCallback(
    (key: string, formatId: string) =>
      patchMedia(key, { selectedFormatId: formatId, error: null }),
    [patchMedia],
  );
  const onMediaFileName = useCallback(
    (key: string, fileName: string) => patchMedia(key, { fileName }),
    [patchMedia],
  );
  const onMediaRemove = useCallback(
    (key: string) => {
      activeMediaReqs.current.delete(key);
      updateMedia((prev) => prev.filter((it) => it.key !== key));
    },
    [updateMedia],
  );
  const onMediaRetry = useCallback((key: string) => void inspectMedia(key), [inspectMedia]);
  const onOpenSettings = useCallback(() => {
    const store = useTasks.getState();
    store.setView("settings");
    store.closeNewTask();
  }, []);

  if (!isOpen) return null;

  const hasCards = btItems.length > 0 || streamItems.length > 0 || mediaItems.length > 0;
  const loading =
    btItems.some((it) => it.status === "loading") ||
    streamItems.some((it) => it.status === "loading") ||
    mediaItems.some((it) => it.status === "loading");

  const needBtResolve = links.bt.length > 0 || btItems.some((it) => it.status === "pending");
  const needStreamResolve =
    links.stream.length > 0 || streamItems.some((it) => it.status === "pending");
  const needVideoResolve =
    links.video.length > 0 || mediaItems.some((it) => it.status === "pending");
  const needResolve = needBtResolve || needStreamResolve || needVideoResolve;

  const readyBt = btItems.filter((it) => it.status === "ready");
  const readyStreams = streamItems.filter((it) => it.status === "ready");
  const readyMedia = mediaItems.filter((it) => it.status === "ready");
  const submitCount = links.http.length + readyBt.length + readyStreams.length + readyMedia.length;

  const filledAdvancedCount =
    (headers.referer.trim() ? 1 : 0) +
    (headers.userAgent.trim() ? 1 : 0) +
    (headers.cookie.trim() ? 1 : 0) +
    (headers.authorization.trim() ? 1 : 0) +
    (expectedSha256.trim() ? 1 : 0);

  const isSingleHf = singleHttpUrl !== null && isHuggingFaceUrl(singleHttpUrl);
  const singleHfConverted =
    singleHttpUrl !== null && normalizedSingleUrl !== null && normalizedSingleUrl !== singleHttpUrl;

  const pickDir = async () => {
    try {
      const d = await open({ directory: true, defaultPath: dir || undefined });
      if (typeof d === "string") setDir(d);
    } catch (e) {
      toast(errorText(e));
    }
  };

  const pickTorrents = async () => {
    try {
      const picked = await open({
        multiple: true,
        directory: false,
        filters: [{ name: "种子", extensions: ["torrent"] }],
      });
      if (picked) addFiles(Array.isArray(picked) ? picked : [picked]);
    } catch (e) {
      toast(errorText(e));
    }
  };

  /** 手动将文本框中的链接作为在线视频页交给 yt-dlp 解析。 */
  const parseAsVideo = () => {
    setError("");
    const targets = [...links.http.filter((u) => /^https?:\/\//i.test(u)), ...links.video];
    if (targets.length === 0) {
      setError("请先在文本框输入 HTTP/HTTPS 视频页面链接");
      return;
    }
    const targetSet = new Set(targets);
    updateText((prev) => removeTokens(prev, (t) => targetSet.has(t)));
    enqueueMediaUrls(targets);
  };

  /** 将探测出 isStream=true 的单链接转入流媒体卡片解析。 */
  const moveSingleToStream = () => {
    if (!singleHttpUrl) return;
    setError("");
    const targetUrl = normalizedSingleUrl ?? singleHttpUrl;
    const savedName = singleFileName.trim() || undefined;
    updateText((prev) => removeTokens(prev, (t) => t === singleHttpUrl));
    enqueueStreamUrls([targetUrl], savedName);
  };

  /** 把文本框里的 BT / 流媒体 / 视频链接移到下方解析列表,并解析所有待解析来源。 */
  const resolveAll = () => {
    setError("");

    const existingBt = new Set(btItemsRef.current.map((it) => it.key));
    const freshBt: BtItem[] = [];
    for (const uri of links.bt) {
      const hash = magnetHash(uri);
      if (!hash) continue;
      const key = magnetKey(hash);
      if (existingBt.has(key)) continue;
      existingBt.add(key);
      freshBt.push({
        key,
        source: { type: "magnet", uri },
        label: uri,
        status: "pending",
        info: null,
        selected: new Set(),
        error: null,
      });
    }

    const streamSet = new Set(links.stream);
    const videoSet = new Set(links.video);
    if (links.bt.length > 0 || streamSet.size > 0 || videoSet.size > 0) {
      updateText((prev) =>
        removeTokens(
          prev,
          (t) => Boolean(resolveMagnet(t)) || streamSet.has(t) || videoSet.has(t),
        ),
      );
    }

    if (freshBt.length > 0) updateBt((prev) => [...prev, ...freshBt]);
    btItemsRef.current
      .filter((it) => it.status === "pending")
      .forEach((it) => void inspectBt(it.key));

    if (links.stream.length > 0) {
      enqueueStreamUrls(links.stream);
    } else {
      streamItemsRef.current
        .filter((it) => it.status === "pending")
        .forEach((it) => void inspectStream(it.key));
    }

    if (links.video.length > 0) {
      enqueueMediaUrls(links.video);
    } else {
      mediaItemsRef.current
        .filter((it) => it.status === "pending")
        .forEach((it) => void inspectMedia(it.key));
    }
  };

  const submit = async () => {
    if (submitCount === 0) {
      setError("请输入下载链接，或添加种子 / 流媒体 / 视频来源");
      return;
    }
    const emptyBt = readyBt.filter((it) => it.selected.size === 0);
    if (emptyBt.length > 0) {
      emptyBt.forEach((it) => patchBt(it.key, { error: "请至少选择一个文件" }));
      setError("有种子未选择任何文件");
      return;
    }
    const emptyStreams = readyStreams.filter(
      (it) => !it.info || !it.info.variants.some((v) => v.id === it.selectedVariantId),
    );
    if (emptyStreams.length > 0) {
      emptyStreams.forEach((it) => patchStream(it.key, { error: "请选择一个可用清晰度" }));
      setError("有流媒体未选择清晰度");
      return;
    }
    const emptyMedia = readyMedia.filter(
      (it) => !it.info || !it.info.formats.some((f) => f.formatId === it.selectedFormatId),
    );
    if (emptyMedia.length > 0) {
      emptyMedia.forEach((it) => patchMedia(it.key, { error: "请选择一个可用格式" }));
      setError("有在线视频未选择格式");
      return;
    }

    const isSingleHttp = links.http.length === 1;
    const shaClean = expectedSha256Ref.current.trim();
    if (isSingleHttp && shaClean && !SHA256_RE.test(shaClean)) {
      setAdvancedOpen(true);
      setError("预期 SHA-256 必须为 64 位十六进制字符");
      return;
    }

    setBusy(true);
    setError("");
    const target = dir || undefined;
    const activeHeaders = buildHeaders(headersRef.current);
    let added = 0;
    let failed = 0;

    // 任务状态以后端事件为准;只补上列表里还没有的任务,避免把「下载中」覆盖回「排队中」
    const adopt = (t: Task) => {
      if (!useTasks.getState().tasks[t.id]) useTasks.getState().upsert(t);
    };

    const httpJob = (async () => {
      if (links.http.length === 0) return;
      const sentItems = links.http.map((raw) => {
        const url = /^https?:\/\//i.test(raw) ? normalizeHfUrl(raw) : raw;
        return { raw, url };
      });
      const rawBySent = new Map(sentItems.map((it) => [it.url, it.raw]));
      try {
        const results = await api.addTasks(
          sentItems.map(({ url }) => ({
            url,
            dir: target,
            connections: conns,
            fileName: isSingleHttp ? singleFileName.trim() || undefined : undefined,
            headers: activeHeaders,
            expectedSha256: isSingleHttp && shaClean ? shaClean.toLowerCase() : undefined,
          })),
        );
        const bad = results.filter((r) => r.error);
        const succeededSent = new Set(results.filter((r) => !r.error).map((r) => r.url));
        const succeededRaw = new Set(
          [...succeededSent].map((u) => rawBySent.get(u) ?? u),
        );
        results.forEach((r) => r.task && adopt(r.task));
        added += results.length - bad.length;
        failed += bad.length;
        // 仅移除本次成功的链接,保留失败项以及提交期间新到达的链接
        updateText((prev) =>
          prev
            .split(/\r?\n/)
            .map((l) => l.trim())
            .filter((l) => l && !succeededSent.has(l) && !succeededRaw.has(l))
            .join("\n"),
        );
        if (bad.length > 0) {
          setError(bad.map((f) => `${f.url}\n  → ${f.error}`).join("\n"));
        }
      } catch (e) {
        failed += links.http.length;
        setError(errorText(e));
      }
    })();

    const btJobs = readyBt.map(async (it) => {
      if (!it.info) return;
      const safe = it.info.files.filter((f) => f.safe).length;
      // 选中全部安全文件时传空数组,由后端展开,避免巨型种子传递大数组
      const files = it.selected.size === safe ? [] : [...it.selected].sort((a, b) => a - b);
      try {
        const task = await api.addTorrent({ infoHash: it.info.infoHash, dir: target, files });
        adopt(task);
        added++;
        onBtRemove(it.key);
      } catch (e) {
        failed++;
        patchBt(it.key, { error: errorText(e) });
      }
    });

    const streamJobs = readyStreams.map(async (it) => {
      const variant = it.info?.variants.find((v) => v.id === it.selectedVariantId);
      if (!it.info || !variant) return;
      try {
        const task = await api.addStream({
          url: it.url,
          variantUrl: variant.url,
          audioUrl: variant.audioUrl,
          streamType: it.info.streamType,
          fileName: it.fileName.trim() || undefined,
          dir: target,
          connections: conns,
          headers: activeHeaders,
        });
        adopt(task);
        added++;
        onStreamRemove(it.key);
      } catch (e) {
        failed++;
        patchStream(it.key, { error: errorText(e) });
      }
    });

    const mediaJobs = readyMedia.map(async (it) => {
      if (!it.info) return;
      try {
        const task = await api.addMedia({
          url: it.url,
          formatId: it.selectedFormatId,
          fileName: it.fileName.trim() || undefined,
          dir: target,
          connections: conns,
          headers: activeHeaders,
        });
        adopt(task);
        added++;
        onMediaRemove(it.key);
      } catch (e) {
        failed++;
        patchMedia(it.key, { error: errorText(e) });
      }
    });

    await Promise.all([httpJob, ...btJobs, ...streamJobs, ...mediaJobs]);
    setBusy(false);

    const remainingLinks = classifyLinks(textRef.current);
    const allCleared =
      failed === 0 &&
      btItemsRef.current.length === 0 &&
      streamItemsRef.current.length === 0 &&
      mediaItemsRef.current.length === 0 &&
      remainingLinks.http.length === 0 &&
      remainingLinks.bt.length === 0 &&
      remainingLinks.stream.length === 0 &&
      remainingLinks.video.length === 0;

    if (allCleared) {
      close();
      useTasks.getState().setView("downloading");
    } else if (added > 0) {
      toast(`已添加 ${added} 个任务`);
    }
  };

  const resolveKindCount =
    (needBtResolve ? 1 : 0) + (needStreamResolve ? 1 : 0) + (needVideoResolve ? 1 : 0);
  const resolveLabel =
    resolveKindCount > 1
      ? "解析来源"
      : needBtResolve
        ? "解析种子"
        : needStreamResolve
          ? "解析流媒体"
          : "解析视频";
  const primaryLabel = busy
    ? "添加中…"
    : needResolve
      ? resolveLabel
      : `开始下载${submitCount > 1 ? `(${submitCount})` : ""}`;
  // 有新的待解析来源时允许继续解析;开始下载需等全部解析结束
  const primaryDisabled = busy || (!needResolve && (loading || submitCount === 0));
  const canParseAsVideo =
    !busy && (links.http.some((u) => /^https?:\/\//i.test(u)) || links.video.length > 0);

  return (
    <div
      className="fixed inset-0 z-40 flex items-center justify-center"
      style={{ background: "rgba(0,0,0,.45)" }}
      onMouseDown={(e) => e.target === e.currentTarget && !busy && close()}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="nt-title"
        className="surface-elevated flex max-h-[90vh] max-w-[92vw] flex-col p-5"
        style={{ width: hasCards ? 680 : 580 }}
      >
        <div className="mb-3 flex items-center">
          <h2 id="nt-title" className="m-0 text-base font-semibold">
            新建下载任务
          </h2>
          <button
            type="button"
            className="icon-btn ml-auto"
            aria-label="关闭"
            onClick={close}
            disabled={busy}
          >
            <X size={16} />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-auto pr-0.5">
          <label className="mb-1 block text-xs" style={{ color: "var(--muted)" }} htmlFor="nt-urls">
            下载链接（每行一个，支持 HTTP/HTTPS、HuggingFace、磁力/迅雷、HLS/DASH、在线视频页）
          </label>
          <textarea
            id="nt-urls"
            ref={area}
            value={text}
            onChange={(e) => updateText(e.target.value)}
            disabled={busy}
            rows={hasCards ? 3 : 5}
            placeholder={
              "https://example.com/file.zip\nhttps://example.com/stream.m3u8\nmagnet:?xt=urn:btih:..."
            }
            className="w-full resize-none rounded-lg p-2 font-mono text-xs"
            style={fieldStyle}
          />
          <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-xs" style={{ color: "var(--muted)" }}>
            <span>直链 {links.http.length}</span>
            {links.bt.length > 0 && (
              <span
                className="rounded px-1.5 py-0.5 text-[11px] font-medium"
                style={{ background: "var(--badge-bt-soft)", color: "var(--badge-bt)" }}
              >
                BT {links.bt.length}
              </span>
            )}
            {links.stream.length > 0 && (
              <span
                className="rounded px-1.5 py-0.5 text-[11px] font-medium"
                style={{ background: "var(--badge-hls-soft)", color: "var(--badge-hls)" }}
              >
                流媒体 {links.stream.length}
              </span>
            )}
            {links.video.length > 0 && (
              <span
                className="rounded px-1.5 py-0.5 text-[11px] font-medium"
                style={{ background: "var(--badge-video-soft)", color: "var(--badge-video)" }}
              >
                视频 {links.video.length}
              </span>
            )}
            <div className="ml-auto flex items-center gap-1.5">
              <button
                type="button"
                className="flex cursor-pointer items-center gap-1 rounded-lg px-2 py-1 disabled:opacity-50"
                style={fieldStyle}
                onClick={parseAsVideo}
                disabled={!canParseAsVideo}
                title="使用 yt-dlp 解析任意视频网页链接"
              >
                <Film size={14} aria-hidden /> 按视频网页解析
              </button>
              <button
                type="button"
                className="flex cursor-pointer items-center gap-1 rounded-lg px-2 py-1 disabled:opacity-50"
                style={fieldStyle}
                onClick={pickTorrents}
                disabled={busy}
              >
                <FileUp size={14} aria-hidden /> 打开种子文件
              </button>
            </div>
          </div>

          {/* 单 HTTP 链接自动探测预览卡片 */}
          {singleHttpUrl && (
            <section
              aria-label="链接探测预览"
              className="mt-3 rounded-lg p-2.5 text-xs"
              style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
            >
              {(isSingleHf || singleHfConverted) && (
                <div className="mb-2 flex flex-wrap items-center gap-1.5">
                  <span
                    className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium"
                    style={{ background: "var(--badge-hf-soft)", color: "var(--badge-hf)" }}
                  >
                    <Sparkles size={11} aria-hidden /> HuggingFace
                  </span>
                  {singleHfConverted && (
                    <span style={{ color: "var(--badge-hf)" }}>
                      已自动转换为 /resolve/ 直链
                    </span>
                  )}
                </div>
              )}

              {probeState.status === "loading" && (
                <div className="flex items-center gap-1.5" style={{ color: "var(--muted)" }} role="status">
                  <Loader2 size={13} className="animate-spin" aria-hidden />
                  正在探测链接信息…
                </div>
              )}

              {probeState.status === "error" && (
                <div className="flex items-start gap-1.5" style={{ color: "var(--warn)" }} role="alert">
                  <AlertCircle size={13} className="mt-0.5 shrink-0" aria-hidden />
                  <span className="min-w-0 flex-1 break-all">
                    探测失败（仍可直接开始下载）：{probeState.error}
                  </span>
                  <button
                    type="button"
                    className="flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5"
                    style={{
                      background: "var(--panel)",
                      border: "1px solid var(--line)",
                      color: "var(--text)",
                    }}
                    onClick={() => setProbeRetryTick((t) => t + 1)}
                    disabled={busy}
                  >
                    <RotateCcw size={12} aria-hidden /> 重试
                  </button>
                </div>
              )}

              {probeState.status === "ready" && (
                <div className="flex flex-col gap-2">
                  <div>
                    <label
                      htmlFor="nt-single-filename"
                      className="mb-1 block text-xs"
                      style={{ color: "var(--muted)" }}
                    >
                      文件名（可编辑）
                    </label>
                    <input
                      id="nt-single-filename"
                      type="text"
                      value={singleFileName}
                      onChange={(e) => {
                        singleFileNameDirtyRef.current = true;
                        setSingleFileName(e.target.value);
                      }}
                      disabled={busy}
                      placeholder={probeState.data.fileName || "自动检测"}
                      className="w-full rounded-lg px-2 py-1 text-xs"
                      style={{
                        background: "var(--panel)",
                        border: "1px solid var(--line)",
                        color: "var(--text)",
                      }}
                    />
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span
                      className="rounded px-1.5 py-0.5 font-mono text-[11px]"
                      style={{
                        background: "var(--panel)",
                        border: "1px solid var(--line)",
                        color: "var(--text)",
                      }}
                    >
                      {probeState.data.size !== null ? formatBytes(probeState.data.size) : "大小未知"}
                    </span>
                    <span
                      className="rounded px-1.5 py-0.5 text-[11px] font-medium"
                      style={
                        probeState.data.acceptRanges
                          ? { background: "var(--brand-soft)", color: "var(--ok)" }
                          : { background: "var(--warn-soft)", color: "var(--warn)" }
                      }
                    >
                      {probeState.data.acceptRanges ? "支持 Range 分段续传" : "不支持 Range（单连接）"}
                    </span>
                    {probeState.data.category !== "other" && (
                      <span
                        className="rounded px-1.5 py-0.5 text-[11px]"
                        style={{
                          background: "var(--panel)",
                          border: "1px solid var(--line)",
                          color: "var(--muted)",
                        }}
                      >
                        {categoryLabel(probeState.data.category)}
                      </span>
                    )}
                    {probeState.data.isHuggingFace && !isSingleHf && (
                      <span
                        className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium"
                        style={{ background: "var(--badge-hf-soft)", color: "var(--badge-hf)" }}
                      >
                        <Sparkles size={11} aria-hidden /> HuggingFace
                      </span>
                    )}
                    {probeShaFilled && (
                      <span
                        className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium"
                        style={{ background: "var(--brand-soft)", color: "var(--ok)" }}
                      >
                        <CheckCircle2 size={11} aria-hidden /> 已自动预填 SHA-256
                      </span>
                    )}
                    {probeState.data.isStream && (
                      <button
                        type="button"
                        className="ml-auto inline-flex cursor-pointer items-center gap-1 rounded px-2 py-0.5 text-[11px] font-medium"
                        style={{ background: "var(--badge-hls-soft)", color: "var(--badge-hls)" }}
                        onClick={moveSingleToStream}
                        disabled={busy}
                      >
                        <Radio size={12} aria-hidden /> 检测到流媒体，点击解析
                      </button>
                    )}
                  </div>
                </div>
              )}

              {probeState.status === "idle" && !isSingleHf && !singleHfConverted && (
                <div style={{ color: "var(--muted)" }}>等待探测链接信息…</div>
              )}
            </section>
          )}

          {/* BT 种子卡片列表 */}
          {btItems.length > 0 && (
            <section aria-label="BT 种子" className="mt-3">
              <div className="mb-1 text-xs" style={{ color: "var(--muted)" }}>
                BT 种子({btItems.length})
              </div>
              <ul className="m-0 flex list-none flex-col gap-2 p-0">
                {btItems.map((it) => (
                  <TorrentCard
                    key={it.key}
                    item={it}
                    busy={busy}
                    onToggle={onBtToggle}
                    onAll={onBtAll}
                    onRemove={onBtRemove}
                    onRetry={onBtRetry}
                  />
                ))}
              </ul>
            </section>
          )}

          {/* 流媒体卡片列表 */}
          {streamItems.length > 0 && (
            <section aria-label="流媒体解析" className="mt-3">
              <div className="mb-1 text-xs" style={{ color: "var(--muted)" }}>
                流媒体 HLS / DASH({streamItems.length})
              </div>
              <ul className="m-0 flex list-none flex-col gap-2 p-0">
                {streamItems.map((it) => (
                  <StreamCard
                    key={it.key}
                    item={it}
                    busy={busy}
                    onSelectVariant={onStreamVariant}
                    onFileNameChange={onStreamFileName}
                    onRemove={onStreamRemove}
                    onRetry={onStreamRetry}
                  />
                ))}
              </ul>
            </section>
          )}

          {/* 在线视频卡片列表 */}
          {mediaItems.length > 0 && (
            <section aria-label="在线视频解析" className="mt-3">
              <div className="mb-1 text-xs" style={{ color: "var(--muted)" }}>
                在线视频({mediaItems.length})
              </div>
              <ul className="m-0 flex list-none flex-col gap-2 p-0">
                {mediaItems.map((it) => (
                  <MediaCard
                    key={it.key}
                    item={it}
                    busy={busy}
                    onSelectFormat={onMediaFormat}
                    onFileNameChange={onMediaFileName}
                    onRemove={onMediaRemove}
                    onRetry={onMediaRetry}
                    onOpenSettings={onOpenSettings}
                  />
                ))}
              </ul>
            </section>
          )}

          <label className="mb-1 mt-3 block text-xs" style={{ color: "var(--muted)" }} htmlFor="nt-dir">
            保存到
          </label>
          <div className="flex gap-2">
            <input
              id="nt-dir"
              type="text"
              value={dir}
              onChange={(e) => setDir(e.target.value)}
              disabled={busy}
              className="min-w-0 flex-1 rounded-lg px-2 py-1.5"
              style={fieldStyle}
            />
            <button
              type="button"
              className="flex cursor-pointer items-center gap-1 rounded-lg px-3"
              style={fieldStyle}
              onClick={pickDir}
              disabled={busy}
            >
              <FolderOpen size={15} aria-hidden /> 浏览
            </button>
          </div>

          <div className="mb-1 mt-3 flex flex-wrap items-center gap-2">
            <label className="text-xs" style={{ color: "var(--muted)" }} htmlFor="nt-conns">
              连接数：{conns}（HTTP / 流媒体）
            </label>
            <div className="ml-auto flex items-center gap-1" role="group" aria-label="连接数快捷预设">
              {CONN_PRESETS.map((preset) => {
                const active = conns === preset;
                return (
                  <button
                    key={preset}
                    type="button"
                    aria-pressed={active}
                    disabled={busy}
                    onClick={() => setConns(preset)}
                    className="cursor-pointer rounded-md px-2 py-0.5 text-xs font-medium transition-colors"
                    style={
                      active
                        ? {
                            background: "var(--brand-soft)",
                            border: "1px solid var(--brand)",
                            color: "var(--brand)",
                          }
                        : fieldStyle
                    }
                  >
                    {preset}
                  </button>
                );
              })}
            </div>
          </div>
          <input
            id="nt-conns"
            type="range"
            min={1}
            max={64}
            value={conns}
            onChange={(e) => setConns(Number(e.target.value))}
            disabled={busy}
            className="w-full"
          />

          {/* 折叠式高级选项 */}
          <div className="mt-3 rounded-lg" style={{ border: "1px solid var(--line)" }}>
            <button
              type="button"
              aria-expanded={advancedOpen}
              aria-controls={advPanelId}
              onClick={() => setAdvancedOpen((v) => !v)}
              className="flex w-full cursor-pointer items-center gap-1.5 rounded-lg border-0 bg-transparent px-3 py-2 text-left text-xs font-medium"
              style={{ color: "var(--text)" }}
            >
              {advancedOpen ? (
                <ChevronDown size={14} aria-hidden />
              ) : (
                <ChevronRight size={14} aria-hidden />
              )}
              <span>高级选项（请求头 / Token / SHA-256）</span>
              {filledAdvancedCount > 0 && (
                <span
                  className="ml-auto rounded px-1.5 py-0.5 text-[11px]"
                  style={{ background: "var(--brand-soft)", color: "var(--brand)" }}
                >
                  已填 {filledAdvancedCount} 项
                </span>
              )}
            </button>

            {advancedOpen && (
              <div
                id={advPanelId}
                className="flex flex-col gap-2.5 px-3 pb-3 pt-1"
                style={{ borderTop: "1px solid var(--line)" }}
              >
                <div
                  className="flex items-center gap-1.5 rounded-md px-2 py-1.5 text-[11px]"
                  style={{ background: "var(--bg)", color: "var(--muted)" }}
                >
                  <ShieldCheck size={13} className="shrink-0" aria-hidden style={{ color: "var(--ok)" }} />
                  Cookie 与 Authorization / HF Token 仅在内存中生效，不写入数据库或日志。
                </div>

                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <div>
                    <label
                      htmlFor="nt-referer"
                      className="mb-1 block text-xs"
                      style={{ color: "var(--muted)" }}
                    >
                      Referer
                    </label>
                    <input
                      id="nt-referer"
                      type="text"
                      value={headers.referer}
                      onChange={(e) => updateHeaders({ referer: e.target.value })}
                      disabled={busy}
                      autoComplete="off"
                      spellCheck={false}
                      placeholder="https://example.com/"
                      className="w-full rounded-lg px-2 py-1 text-xs font-mono"
                      style={fieldStyle}
                    />
                  </div>
                  <div>
                    <label
                      htmlFor="nt-ua"
                      className="mb-1 block text-xs"
                      style={{ color: "var(--muted)" }}
                    >
                      User-Agent
                    </label>
                    <input
                      id="nt-ua"
                      type="text"
                      value={headers.userAgent}
                      onChange={(e) => updateHeaders({ userAgent: e.target.value })}
                      disabled={busy}
                      autoComplete="off"
                      spellCheck={false}
                      placeholder="留空则使用默认 UA"
                      className="w-full rounded-lg px-2 py-1 text-xs font-mono"
                      style={fieldStyle}
                    />
                  </div>
                </div>

                <div>
                  <label
                    htmlFor="nt-cookie"
                    className="mb-1 flex items-center gap-1.5 text-xs"
                    style={{ color: "var(--muted)" }}
                  >
                    <span>Cookie</span>
                    <span className="inline-flex items-center gap-0.5 text-[11px]" style={{ color: "var(--ok)" }}>
                      <Lock size={10} aria-hidden /> 仅在内存中生效，不写入数据库或日志
                    </span>
                  </label>
                  <input
                    id="nt-cookie"
                    type="text"
                    value={headers.cookie}
                    onChange={(e) => updateHeaders({ cookie: e.target.value })}
                    disabled={busy}
                    autoComplete="off"
                    spellCheck={false}
                    placeholder="name=value; ..."
                    className="w-full rounded-lg px-2 py-1 text-xs font-mono"
                    style={fieldStyle}
                  />
                </div>

                <div>
                  <label
                    htmlFor="nt-auth"
                    className="mb-1 flex items-center gap-1.5 text-xs"
                    style={{ color: "var(--muted)" }}
                  >
                    <span>Authorization / HF Token</span>
                    <span className="inline-flex items-center gap-0.5 text-[11px]" style={{ color: "var(--ok)" }}>
                      <Lock size={10} aria-hidden /> 仅在内存中生效，不写入数据库或日志
                    </span>
                  </label>
                  <div className="flex items-center gap-1.5">
                    <input
                      id="nt-auth"
                      type={showAuth ? "text" : "password"}
                      value={headers.authorization}
                      onChange={(e) => updateHeaders({ authorization: e.target.value })}
                      disabled={busy}
                      autoComplete="off"
                      spellCheck={false}
                      placeholder="Bearer hf_... 或完整 Authorization 头值"
                      className="min-w-0 flex-1 rounded-lg px-2 py-1 text-xs font-mono"
                      style={fieldStyle}
                    />
                    <button
                      type="button"
                      className="icon-btn shrink-0"
                      style={{
                        border: "1px solid var(--line)",
                        background: "var(--bg)",
                        color: "var(--text)",
                        width: 28,
                        height: 28,
                      }}
                      aria-label={showAuth ? "隐藏 Token" : "显示 Token"}
                      aria-pressed={showAuth}
                      onClick={() => setShowAuth((v) => !v)}
                      disabled={busy}
                    >
                      {showAuth ? <EyeOff size={14} aria-hidden /> : <Eye size={14} aria-hidden />}
                    </button>
                  </div>
                </div>

                <div>
                  <label
                    htmlFor="nt-sha256"
                    className="mb-1 flex items-center gap-1.5 text-xs"
                    style={{ color: "var(--muted)" }}
                  >
                    <span>预期 SHA-256（可选，仅单个 HTTP 链接）</span>
                    {probeShaFilled && (
                      <span style={{ color: "var(--ok)" }}>已从响应头自动预填</span>
                    )}
                  </label>
                  <input
                    id="nt-sha256"
                    type="text"
                    value={expectedSha256}
                    onChange={(e) => updateExpectedSha256(e.target.value, false)}
                    disabled={busy || links.http.length > 1}
                    autoComplete="off"
                    spellCheck={false}
                    placeholder="64 位十六进制 SHA-256 校验值"
                    className="w-full rounded-lg px-2 py-1 text-xs font-mono disabled:opacity-60"
                    style={fieldStyle}
                  />
                </div>
              </div>
            )}
          </div>

          {error && (
            <pre
              role="alert"
              className="mt-3 max-h-28 overflow-auto whitespace-pre-wrap rounded-lg p-2 text-xs"
              style={{ background: "var(--bg)", color: "var(--danger)" }}
            >
              {error}
            </pre>
          )}
        </div>

        <div className="mt-4 flex justify-end gap-2">
          <button
            type="button"
            className="cursor-pointer rounded-lg px-4 py-1.5"
            style={fieldStyle}
            onClick={close}
            disabled={busy}
          >
            取消
          </button>
          <button
            type="button"
            className="cursor-pointer rounded-lg border-0 px-4 py-1.5 font-medium text-white disabled:opacity-50"
            style={{ background: "var(--brand)" }}
            onClick={needResolve ? resolveAll : submit}
            disabled={primaryDisabled}
          >
            {loading && !busy && !needResolve ? "解析中…" : primaryLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
