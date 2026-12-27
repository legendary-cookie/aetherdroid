import React, { useEffect, useRef, useState } from 'react';
import {
  Camera, Keyboard, Maximize2, Minimize2, Pin, RotateCw, Settings,
  Smartphone, ArrowLeft, Home, Square, Play, Pause, Plus, Save, Sliders,
} from 'lucide-react';
import {
  AetherClient, InstanceView,
  nativeSetAlwaysOnTop, nativeSetFullscreen, nativeSetMiniMode,
} from '../api';

interface KeyPin {
  id: string;
  label: string;
  kind: 'tap' | 'dpad' | 'aim' | 'skill';
  x: number; // 0..1
  y: number; // 0..1
}

interface Props {
  client: AetherClient | null;
  instances: InstanceView[];
  selectedId: string;
  onSelectId: (id: string) => void;
  onOpenSettings: (inst: InstanceView) => void;
  onToast: (msg: string) => void;
}

const DEFAULT_PINS: KeyPin[] = [
  { id: 'dpad', label: 'WASD', kind: 'dpad', x: 0.16, y: 0.74 },
  { id: 'atk', label: 'Space', kind: 'tap', x: 0.84, y: 0.76 },
  { id: 's1', label: 'Q', kind: 'skill', x: 0.75, y: 0.64 },
  { id: 's2', label: 'E', kind: 'skill', x: 0.88, y: 0.56 },
  { id: 's3', label: 'R', kind: 'skill', x: 0.72, y: 0.84 },
];

export const LiveViewportView: React.FC<Props> = ({
  client, instances, selectedId, onSelectId, onOpenSettings, onToast,
}) => {
  const active = instances.find((i) => i.config.id === selectedId) || instances[0] || null;
  const [streaming, setStreaming] = useState(true);
  const [frameUrl, setFrameUrl] = useState<string | null>(null);
  const [frameMs, setFrameMs] = useState<number>(0);
  const [streamFps, setStreamFps] = useState<number>(0);
  const [keymapMode, setKeymapMode] = useState(false);
  const [pins, setPins] = useState<KeyPin[]>(DEFAULT_PINS);
  const [overlayOpacity, setOverlayOpacity] = useState(0.8);
  const [draggingPin, setDraggingPin] = useState<string | null>(null);
  const [pinned, setPinned] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [miniMode, setMiniMode] = useState(false);
  const [syncAll, setSyncAll] = useState(false);
  const stageRef = useRef<HTMLDivElement>(null);
  const dragStartRef = useRef<{ x: number; y: number; t: number } | null>(null);

  const isRunning = active && (active.metrics.state === 'running' || active.metrics.state === 'afk_headless');

  // Continuous live frame loop (zero-overlap sequential fetch)
  useEffect(() => {
    if (!client || !active || !isRunning || !streaming) return;
    let cancelled = false;
    let prevUrl: string | null = null;

    const loop = async () => {
      while (!cancelled) {
        const t0 = performance.now();
        try {
          const url = await client.fetchImageUrl(`/api/v1/instances/${active.config.id}/screen.png`);
          if (cancelled) {
            URL.revokeObjectURL(url);
            break;
          }
          const dt = Math.max(1, performance.now() - t0);
          setFrameMs(Math.round(dt));
          setStreamFps(Math.round((1000 / dt) * 10) / 10);
          setFrameUrl(url);
          if (prevUrl) URL.revokeObjectURL(prevUrl);
          prevUrl = url;
        } catch {
          await new Promise((r) => setTimeout(r, 800));
        }
        await new Promise((r) => setTimeout(r, 60));
      }
    };
    loop();
    return () => {
      cancelled = true;
      if (prevUrl) URL.revokeObjectURL(prevUrl);
    };
  }, [client, active?.config.id, isRunning, streaming]);

  // Keyboard shortcuts & Android key forwarding
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement)?.tagName === 'INPUT') return;
      if (e.key === 'F11') {
        e.preventDefault();
        const next = !fullscreen;
        setFullscreen(next);
        nativeSetFullscreen(next);
        return;
      }
      if (e.altKey && e.key.toLowerCase() === 'g') {
        e.preventDefault();
        const next = !miniMode;
        setMiniMode(next);
        nativeSetMiniMode(next);
        return;
      }
      if (!client || !active || !isRunning || keymapMode) return;
      if (e.key === 'Escape') sendKey(4);
      else if (e.key === 'Home') sendKey(3);
      else if (e.key === 'Enter') sendKey(66);
      else {
        const match = pins.find((p) => p.label.toLowerCase() === e.key.toLowerCase());
        if (match) {
          const tx = Math.round(match.x * active.config.display.width);
          const ty = Math.round(match.y * active.config.display.height);
          sendTouch(tx, ty);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [client, active, isRunning, keymapMode, pins, fullscreen, miniMode]);

  const sendTouch = async (x: number, y: number) => {
    if (!client || !active) return;
    const path = syncAll ? '/api/v1/instances/sync/touch' : `/api/v1/instances/${active.config.id}/touch`;
    try {
      await client.post(path, { pointer_id: 0, x, y, action: 'tap' });
    } catch {}
  };

  const sendKey = async (keycode: number) => {
    if (!client || !active) return;
    const path = syncAll ? '/api/v1/instances/sync/key' : `/api/v1/instances/${active.config.id}/key`;
    try {
      await client.post(path, { keycode });
    } catch {}
  };

  const toAndroidCoords = (clientX: number, clientY: number) => {
    const stage = stageRef.current;
    if (!stage || !active) return { x: 0, y: 0, nx: 0, ny: 0 };
    const r = stage.getBoundingClientRect();
    const nx = Math.max(0, Math.min(1, (clientX - r.left) / r.width));
    const ny = Math.max(0, Math.min(1, (clientY - r.top) / r.height));
    return {
      x: Math.round(nx * active.config.display.width),
      y: Math.round(ny * active.config.display.height),
      nx,
      ny,
    };
  };

  const onStageMouseDown = (e: React.MouseEvent) => {
    if (keymapMode || !isRunning) return;
    const pt = toAndroidCoords(e.clientX, e.clientY);
    dragStartRef.current = { x: pt.x, y: pt.y, t: performance.now() };
  };

  const onStageMouseUp = async (e: React.MouseEvent) => {
    if (draggingPin) { setDraggingPin(null); return; }
    if (keymapMode || !isRunning || !dragStartRef.current || !client || !active) return;
    const start = dragStartRef.current;
    dragStartRef.current = null;
    const end = toAndroidCoords(e.clientX, e.clientY);
    const dist = Math.hypot(end.x - start.x, end.y - start.y);
    if (dist > 28) {
      const dur = Math.max(60, Math.min(1200, Math.round(performance.now() - start.t)));
      await client.post(`/api/v1/instances/${active.config.id}/swipe`, {
        x1: start.x, y1: start.y, x2: end.x, y2: end.y, duration_ms: dur,
      });
    } else {
      await sendTouch(end.x, end.y);
    }
  };

  const onStageMouseMove = (e: React.MouseEvent) => {
    if (!draggingPin || !stageRef.current) return;
    const r = stageRef.current.getBoundingClientRect();
    const nx = Math.max(0.04, Math.min(0.96, (e.clientX - r.left) / r.width));
    const ny = Math.max(0.04, Math.min(0.96, (e.clientY - r.top) / r.height));
    setPins((prev) => prev.map((p) => (p.id === draggingPin ? { ...p, x: nx, y: ny } : p)));
  };

  const saveKeymap = async () => {
    if (!client) return;
    try {
      await client.post('/api/v1/keymaps', {
        name: `${active?.config.name || 'Default'} Gaming Profile`,
        package_name: null,
        bindings: pins.map((p) => ({
          key: p.label,
          action: { Tap: { x: p.x, y: p.y } },
        })),
      });
      onToast('Keymap profile saved to daemon');
      setKeymapMode(false);
    } catch (e) {
      onToast(`Save keymap failed: ${String(e)}`);
    }
  };

  return (
    <div className="col" style={{ gap: 12 }}>
      {/* Top Gaming Control Bar (MuMuPlayer-inspired, zero ads) */}
      <div className="filter-strip" style={{ justifyContent: 'space-between' }}>
        <div className="row">
          <Smartphone size={15} color="var(--accent)" />
          <select value={active?.config.id || ''} onChange={(e) => onSelectId(e.target.value)}>
            {instances.map((i) => (
              <option key={i.config.id} value={i.config.id}>
                {i.config.name} ({i.metrics.state})
              </option>
            ))}
          </select>
          <span className={`pill ${isRunning ? 'ok' : ''}`}>
            {isRunning ? `LIVE · ${streamFps} fps · ${frameMs} ms` : 'OFFLINE'}
          </span>
          <label className="row" style={{ fontSize: 12, cursor: 'pointer' }}>
            <input type="checkbox" checked={syncAll} onChange={(e) => setSyncAll(e.target.checked)} />
            <span>Sync All Instances</span>
          </label>
        </div>

        <div className="row">
          <button onClick={() => setStreaming((s) => !s)} title="Pause/Resume live viewport">
            {streaming ? <Pause size={14} /> : <Play size={14} />} {streaming ? 'Pause' : 'Resume'}
          </button>
          <button className={keymapMode ? 'primary' : ''} onClick={() => setKeymapMode((k) => !k)}>
            <Keyboard size={14} /> Keymapping
          </button>
          <button onClick={() => sendKey(4)} title="Android Back (Esc)"><ArrowLeft size={14} /></button>
          <button onClick={() => sendKey(3)} title="Android Home"><Home size={14} /></button>
          <button onClick={() => sendKey(187)} title="Recents"><Square size={13} /></button>
          <button
            className={pinned ? 'primary' : ''}
            onClick={() => { const n = !pinned; setPinned(n); nativeSetAlwaysOnTop(n); }}
            title="Pin Window to Top"
          >
            <Pin size={14} />
          </button>
          <button
            className={miniMode ? 'primary' : ''}
            onClick={() => { const n = !miniMode; setMiniMode(n); nativeSetMiniMode(n); }}
            title="Mini Mode (Alt+G)"
          >
            <Minimize2 size={14} />
          </button>
          <button
            onClick={() => { const n = !fullscreen; setFullscreen(n); nativeSetFullscreen(n); }}
            title="Full-Screen (F11)"
          >
            <Maximize2 size={14} />
          </button>
          {active && (
            <button onClick={() => onOpenSettings(active)} title="Device Settings">
              <Settings size={14} />
            </button>
          )}
        </div>
      </div>

      <div className="viewport-shell">
        {/* Interactive Android Display Canvas */}
        <div
          ref={stageRef}
          className="viewport-stage"
          onMouseDown={onStageMouseDown}
          onMouseUp={onStageMouseUp}
          onMouseMove={onStageMouseMove}
        >
          {frameUrl ? (
            <img src={frameUrl} alt="Live Android Viewport" draggable={false} />
          ) : (
            <div className="col" style={{ alignItems: 'center', color: 'var(--muted)' }}>
              <Smartphone size={36} />
              <div style={{ fontWeight: 600 }}>
                {isRunning ? 'Connecting to Android display pipeline…' : 'Start an Android instance to stream live display'}
              </div>
              <div className="muted">Click to tap · Drag to swipe · Press mapped keys or Esc/Home</div>
            </div>
          )}

          {/* NoxPlayer-style Drag-and-Drop Keymap Pins */}
          {(keymapMode || overlayOpacity > 0.05) && frameUrl && pins.map((p) => (
            <div
              key={p.id}
              className={`keymap-pin ${p.kind === 'dpad' ? 'dpad' : ''}`}
              style={{
                left: `${p.x * 100}%`,
                top: `${p.y * 100}%`,
                opacity: keymapMode ? 0.95 : overlayOpacity * 0.45,
                pointerEvents: keymapMode ? 'auto' : 'none',
              }}
              onMouseDown={(e) => {
                if (!keymapMode) return;
                e.stopPropagation();
                setDraggingPin(p.id);
              }}
            >
              {p.label}
            </div>
          ))}
        </div>

        {/* Right Panel: NoxPlayer Keymap Palette OR Quick Gaming Tools */}
        <div className="panel col" style={{ gap: 12 }}>
          <div className="panel-title">
            <span>{keymapMode ? 'Keymapping Editor' : 'Gaming & Input Controls'}</span>
            <Sliders size={13} />
          </div>

          {keymapMode ? (
            <>
              <div className="muted">Drag controls directly onto the game screen. Click Save to persist to daemon.</div>
              <div className="row">
                <button onClick={() => setPins((prev) => [...prev, { id: `k_${Date.now()}`, label: 'F', kind: 'tap', x: 0.5, y: 0.5 }])}>
                  <Plus size={13} /> Single Tap
                </button>
                <button onClick={() => setPins((prev) => [...prev, { id: `d_${Date.now()}`, label: 'WASD', kind: 'dpad', x: 0.2, y: 0.7 }])}>
                  <Plus size={13} /> D-Pad
                </button>
                <button onClick={() => setPins((prev) => [...prev, { id: `a_${Date.now()}`, label: 'RMB', kind: 'aim', x: 0.65, y: 0.45 }])}>
                  <Plus size={13} /> Aim/Shoot
                </button>
              </div>
              <div className="col" style={{ gap: 4 }}>
                <label className="muted">Overlay Opacity: {Math.round(overlayOpacity * 100)}%</label>
                <input
                  type="range" min={0} max={1} step={0.05}
                  value={overlayOpacity}
                  onChange={(e) => setOverlayOpacity(Number(e.target.value))}
                />
              </div>
              <div className="col" style={{ maxHeight: 220, overflowY: 'auto' }}>
                {pins.map((p) => (
                  <div key={p.id} className="row" style={{ justifyContent: 'space-between' }}>
                    <input
                      value={p.label}
                      onChange={(e) => setPins((prev) => prev.map((x) => (x.id === p.id ? { ...x, label: e.target.value } : x)))}
                      style={{ width: 82 }}
                    />
                    <span className="muted">{Math.round(p.x * 100)}%, {Math.round(p.y * 100)}%</span>
                    <button className="danger" style={{ padding: '2px 7px' }} onClick={() => setPins((prev) => prev.filter((x) => x.id !== p.id))}>×</button>
                  </div>
                ))}
              </div>
              <div className="row" style={{ marginTop: 'auto' }}>
                <button className="primary" style={{ flex: 1 }} onClick={saveKeymap}><Save size={14} /> Save Profile</button>
                <button onClick={() => setKeymapMode(false)}>Done</button>
              </div>
            </>
          ) : (
            <>
              <div className="col">
                <div className="setting-row" style={{ marginBottom: 0 }}>
                  <div><div className="setting-row-title">Resolution</div><div className="setting-row-desc">{active ? `${active.config.display.width}×${active.config.display.height} · ${active.config.display.dpi} DPI` : '—'}</div></div>
                  <span className="pill accent">{active?.config.display.fps_limit || 60} FPS</span>
                </div>
                <div className="setting-row" style={{ marginBottom: 0 }}>
                  <div><div className="setting-row-title">Graphics</div><div className="setting-row-desc">{active?.config.graphics || 'vulkan'}</div></div>
                  <span className="pill ok">GPU HW</span>
                </div>
              </div>
              <div className="panel-title" style={{ marginTop: 6 }}>Quick Actions</div>
              <button onClick={() => {
                if (!frameUrl) return;
                const a = document.createElement('a');
                a.href = frameUrl;
                a.download = `aetherdroid-${active?.config.name || 'shot'}.png`;
                a.click();
                onToast('Screenshot saved');
              }}>
                <Camera size={14} /> Save Screenshot (F9)
              </button>
              <button onClick={() => sendKey(24)}>Volume Up</button>
              <button onClick={() => sendKey(25)}>Volume Down</button>
              <button onClick={() => {
                if (!active || !client) return;
                const w = active.config.display.width;
                const h = active.config.display.height;
                client.post(`/api/v1/instances/${active.config.id}/config`, { width: h, height: w })
                  .then(() => onToast('Orientation swapped (restart instance to apply)'));
              }}>
                <RotateCw size={14} /> Swap Portrait / Landscape
              </button>
              <button className="primary" onClick={() => setKeymapMode(true)}>
                <Keyboard size={14} /> Open Keymapping Editor
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
};
