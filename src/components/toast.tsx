import { useEffect, useState } from "react";

type Listener = (msg: string) => void;
const listeners = new Set<Listener>();

export function toast(msg: string) {
  listeners.forEach((l) => l(msg));
}

export function ToastHost() {
  const [items, setItems] = useState<{ id: number; msg: string }[]>([]);

  useEffect(() => {
    let n = 0;
    const l: Listener = (msg) => {
      const id = ++n;
      setItems((s) => [...s.slice(-3), { id, msg }]);
      setTimeout(() => setItems((s) => s.filter((x) => x.id !== id)), 4500);
    };
    listeners.add(l);
    return () => {
      listeners.delete(l);
    };
  }, []);

  return (
    <div className="pointer-events-none fixed bottom-10 right-4 z-50 flex flex-col gap-2" role="status" aria-live="polite">
      {items.map((i) => (
        <div
          key={i.id}
          className="pointer-events-auto max-w-sm rounded-lg px-4 py-2 shadow-lg"
          style={{ background: "var(--text)", color: "var(--bg)" }}
        >
          {i.msg}
        </div>
      ))}
    </div>
  );
}
