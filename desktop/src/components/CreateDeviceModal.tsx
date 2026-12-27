import React, { useState } from 'react';
import { Monitor, Smartphone, X, HardDrive } from 'lucide-react';

export interface CreateDevicePayload {
  name: string;
  count: number;
  image_id: string;
  orientation: 'landscape' | 'portrait';
  mode: string;
  small_disk_mode: boolean;
  vcpus: number;
  ram_mb: number;
  backend: string;
  headless: boolean;
}

interface Props {
  onClose: () => void;
  onCreate: (payload: CreateDevicePayload) => Promise<void>;
}

const MODE_DESC: Record<string, string> = {
  performance: 'Maximum CPU/GPU priority and 120 FPS headroom. Best for 1–2 active games.',
  balanced: 'Balanced frame pacing and memory footprint. Ideal for daily gaming and apps.',
  eco: 'Reduced CPU priority and 30 FPS cap for quiet, low-power operation.',
  afk: 'Headless or low-FPS background execution with memory trim and crash watchdog.',
  multi_instance: 'Optimized for 3–8 simultaneous instances with 256 MB VM heap and CoW overlays.',
};

export const CreateDeviceModal: React.FC<Props> = ({ onClose, onCreate }) => {
  const [name, setName] = useState('Android-Gaming');
  const [imageId, setImageId] = useState('aosp-14-x86_64');
  const [orientation, setOrientation] = useState<'landscape' | 'portrait'>('landscape');
  const [count, setCount] = useState(1);
  const [mode, setMode] = useState('balanced');
  const [smallDisk, setSmallDisk] = useState(true);
  const [showAdv, setShowAdv] = useState(false);
  const [vcpus, setVcpus] = useState(4);
  const [ramMb, setRamMb] = useState(4096);
  const [backend, setBackend] = useState('aosp_whpx');
  const [headless, setHeadless] = useState(false);
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    setBusy(true);
    try {
      await onCreate({
        name: name.trim() || 'Android-Device',
        count,
        image_id: imageId,
        orientation,
        mode,
        small_disk_mode: smallDisk,
        vcpus,
        ram_mb: ramMb,
        backend,
        headless: headless || mode === 'afk',
      });
      onClose();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" style={{ maxWidth: 580 }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <h2>Create Android Device</h2>
          <button className="ghost icon-btn" onClick={onClose}><X size={16} /></button>
        </div>
        <div className="modal-body col" style={{ gap: 14 }}>
          <div className="col" style={{ gap: 5 }}>
            <label className="muted">Device Name</label>
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Gaming-Main" />
          </div>

          <div className="col" style={{ gap: 6 }}>
            <label className="muted">Android System Image (Shared Read-Only Base)</label>
            <div className="seg-group">
              <button className={`seg-btn ${imageId === 'aosp-14-x86_64' ? 'active' : ''}`} onClick={() => setImageId('aosp-14-x86_64')}>
                Android 14 (API 34 · Installed)
              </button>
              <button className={`seg-btn ${imageId === 'aosp-15-x86_64' ? 'active' : ''}`} onClick={() => setImageId('aosp-15-x86_64')}>
                Android 15 (Preview)
              </button>
            </div>
          </div>

          <div className="col" style={{ gap: 6 }}>
            <label className="muted">Screen Orientation</label>
            <div className="seg-group">
              <button className={`seg-btn ${orientation === 'landscape' ? 'active' : ''}`} onClick={() => setOrientation('landscape')}>
                <Monitor size={14} /> Landscape (1920×1080)
              </button>
              <button className={`seg-btn ${orientation === 'portrait' ? 'active' : ''}`} onClick={() => setOrientation('portrait')}>
                <Smartphone size={14} /> Portrait (1080×1920)
              </button>
            </div>
          </div>

          <div className="row" style={{ justifyContent: 'space-between' }}>
            <div className="col" style={{ gap: 4, flex: 1 }}>
              <label className="muted">Number of Devices (Batch Create)</label>
              <input type="number" min={1} max={8} value={count} onChange={(e) => setCount(Math.max(1, Math.min(8, Number(e.target.value) || 1)))} style={{ width: 110 }} />
            </div>
            <div className="col" style={{ gap: 4, flex: 1 }}>
              <label className="muted">Small Disk Mode (3 GB Sparse CoW)</label>
              <label className="row" style={{ cursor: 'pointer' }}>
                <input type="checkbox" checked={smallDisk} onChange={(e) => setSmallDisk(e.target.checked)} />
                <HardDrive size={14} /> <span>{smallDisk ? 'Enabled (3 GB thin overlay)' : 'Standard (16 GB)'}</span>
              </label>
            </div>
          </div>

          <div className="col" style={{ gap: 6 }}>
            <label className="muted">Operation Mode</label>
            <div className="seg-group">
              {(['performance', 'balanced', 'eco', 'afk', 'multi_instance'] as const).map((m) => (
                <button key={m} className={`seg-btn ${mode === m ? 'active' : ''}`} onClick={() => {
                  setMode(m);
                  if (m === 'performance') { setVcpus(4); setRamMb(4096); }
                  else if (m === 'balanced') { setVcpus(4); setRamMb(3072); }
                  else if (m === 'eco' || m === 'afk') { setVcpus(2); setRamMb(2048); }
                  else if (m === 'multi_instance') { setVcpus(2); setRamMb(2048); }
                }}>
                  {m.replace('_', ' ')}
                </button>
              ))}
            </div>
            <div className="muted">{MODE_DESC[mode]}</div>
          </div>

          <div>
            <button className="ghost" style={{ color: 'var(--accent)', padding: '2px 0' }} onClick={() => setShowAdv((v) => !v)}>
              {showAdv ? 'Hide advanced options ▲' : 'Advanced options (CPU, RAM, Backend, Headless) ▼'}
            </button>
          </div>

          {showAdv && (
            <div className="grid-2" style={{ gridTemplateColumns: '1fr 1fr', gap: 10 }}>
              <div className="col"><label className="muted">CPU Cores</label><input type="number" min={1} max={16} value={vcpus} onChange={(e) => setVcpus(Number(e.target.value))} /></div>
              <div className="col"><label className="muted">Memory (MB)</label><input type="number" step={512} min={1024} max={16384} value={ramMb} onChange={(e) => setRamMb(Number(e.target.value))} /></div>
              <div className="col">
                <label className="muted">Virtualization Backend</label>
                <select value={backend} onChange={(e) => setBackend(e.target.value)}>
                  <option value="aosp_whpx">AOSP WHPX + gfxstream (Recommended)</option>
                  <option value="whpx_native">Native Rust WHPX MicroVM</option>
                  <option value="qemu_whpx">QEMU WHPX</option>
                </select>
              </div>
              <div className="col">
                <label className="muted">Headless AFK Launch</label>
                <label className="row" style={{ marginTop: 6 }}><input type="checkbox" checked={headless} onChange={(e) => setHeadless(e.target.checked)} /> Start without window (-no-window)</label>
              </div>
            </div>
          )}
        </div>
        <div className="modal-footer">
          <button onClick={onClose}>Cancel</button>
          <button className="primary" disabled={busy} onClick={submit}>
            {busy ? 'Creating…' : count > 1 ? `Create ${count} Devices` : 'Create Device'}
          </button>
        </div>
      </div>
    </div>
  );
};
