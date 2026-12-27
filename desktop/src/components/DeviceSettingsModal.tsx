import React, { useState } from 'react';
import { Cpu, Monitor, Volume2, Network, Smartphone, Code2, Sliders, X } from 'lucide-react';
import { InstanceView } from '../api';

interface Props {
  instance: InstanceView;
  onClose: () => void;
  onSave: (id: string, patch: Record<string, unknown>, mode?: string) => Promise<void>;
  onTrim: (id: string) => Promise<void>;
}

type Tab = 'performance' | 'display' | 'sound' | 'network' | 'model' | 'developer' | 'others';

const MODEL_PRESETS = [
  { label: 'Samsung Galaxy S24 Ultra', mfg: 'Samsung', model: 'SM-S928B' },
  { label: 'Samsung Galaxy A53 5G', mfg: 'Samsung', model: 'SM-A536E' },
  { label: 'ASUS ROG Phone 8 Pro', mfg: 'ASUS', model: 'ASUS_AI2401' },
  { label: 'Google Pixel 8 Pro', mfg: 'Google', model: 'Pixel 8 Pro' },
  { label: 'OnePlus 12', mfg: 'OnePlus', model: 'CPH2581' },
];

export const DeviceSettingsModal: React.FC<Props> = ({ instance, onClose, onSave, onTrim }) => {
  const c = instance.config;
  const [tab, setTab] = useState<Tab>('performance');
  const [name, setName] = useState(c.name);
  const [graphics, setGraphics] = useState(c.graphics);
  const [vcpus, setVcpus] = useState(c.vcpus);
  const [ramMb, setRamMb] = useState(c.ram_mb);
  const [mode, setMode] = useState(c.mode);
  const [diskGb, setDiskGb] = useState(c.disk_size_gb || 16);
  const [width, setWidth] = useState(c.display.width);
  const [height, setHeight] = useState(c.display.height);
  const [dpi, setDpi] = useState(c.display.dpi);
  const [fpsLimit, setFpsLimit] = useState(c.display.fps_limit);
  const [headless, setHeadless] = useState(c.display.headless);
  const [audioEnabled, setAudioEnabled] = useState(c.audio_enabled);
  const [rootEnabled, setRootEnabled] = useState(c.root_enabled);
  const [manufacturer, setManufacturer] = useState(c.device.manufacturer);
  const [model, setModel] = useState(c.device.model);
  const [saving, setSaving] = useState(false);

  const applyPreset = (preset: string) => {
    if (preset === 'low') { setVcpus(2); setRamMb(2048); setMode('eco'); }
    else if (preset === 'medium') { setVcpus(4); setRamMb(4096); setMode('balanced'); }
    else if (preset === 'high') { setVcpus(6); setRamMb(8192); setMode('performance'); }
  };

  const applyRes = (val: string) => {
    const [w, h, d] = val.split('x').map(Number);
    if (w && h && d) { setWidth(w); setHeight(h); setDpi(d); }
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      await onSave(c.id, {
        name, vcpus, ram_mb: ramMb, disk_size_gb: diskGb, graphics,
        audio_enabled: audioEnabled, root_enabled: rootEnabled,
        width, height, dpi, fps_limit: fpsLimit, headless, manufacturer, model,
      }, mode);
      onClose();
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <h2>Device Settings — {c.name}</h2>
          <button className="ghost icon-btn" onClick={onClose}><X size={16} /></button>
        </div>
        <div className="settings-split">
          <div className="settings-nav">
            {([
              ['performance', 'Performance', <Cpu size={14} />],
              ['display', 'Display', <Monitor size={14} />],
              ['sound', 'Sound', <Volume2 size={14} />],
              ['network', 'Network', <Network size={14} />],
              ['model', 'Model', <Smartphone size={14} />],
              ['developer', 'Developer', <Code2 size={14} />],
              ['others', 'Others', <Sliders size={14} />],
            ] as [Tab, string, React.ReactNode][]).map(([id, label, icon]) => (
              <button key={id} className={tab === id ? 'active' : ''} onClick={() => setTab(id)}>
                {icon} {label}
              </button>
            ))}
          </div>

          <div className="modal-body">
            {tab === 'performance' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Graphics Renderer</div>
                    <div className="setting-row-desc">Switch between native Vulkan/Host GPU, ANGLE, or SwiftShader fallback</div>
                  </div>
                  <select value={graphics} onChange={(e) => setGraphics(e.target.value)}>
                    <option value="vulkan">Vulkan / Host GPU (Recommended)</option>
                    <option value="angle">ANGLE (Direct3D 11)</option>
                    <option value="opengl_es">OpenGL ES Host</option>
                    <option value="swiftshader">SwiftShader (CPU Fallback)</option>
                  </select>
                </div>

                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Performance Preset</div>
                    <div className="setting-row-desc">Quick-configure CPU cores, RAM allocation, and governor mode</div>
                  </div>
                  <select onChange={(e) => applyPreset(e.target.value)} defaultValue="custom">
                    <option value="custom">Custom ({vcpus} Cores, {(ramMb / 1024).toFixed(0)} GB)</option>
                    <option value="low">Low (2 Cores, 2 GB — Multi-Instance / AFK)</option>
                    <option value="medium">Medium (4 Cores, 4 GB — Balanced)</option>
                    <option value="high">High (6 Cores, 8 GB — Max Gaming)</option>
                  </select>
                </div>

                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">CPU Cores & Guest RAM</div>
                    <div className="setting-row-desc">Explicit vCPU count and guest memory ceiling</div>
                  </div>
                  <div className="row">
                    <input type="number" min={1} max={16} value={vcpus} onChange={(e) => setVcpus(Number(e.target.value))} style={{ width: 70 }} />
                    <span className="muted">cores</span>
                    <input type="number" step={512} min={1024} max={16384} value={ramMb} onChange={(e) => setRamMb(Number(e.target.value))} style={{ width: 88 }} />
                    <span className="muted">MB</span>
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Smart Memory Optimization</div>
                    <div className="setting-row-desc">Actively reclaim idle working-set pages for long-running AFK instances</div>
                  </div>
                  <button onClick={() => onTrim(c.id)}>Trim Memory Now</button>
                </div>
              </>
            )}

            {tab === 'display' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Resolution Preset</div>
                    <div className="setting-row-desc">Tablet landscape or smartphone portrait aspect ratios</div>
                  </div>
                  <select value={`${width}x${height}x${dpi}`} onChange={(e) => applyRes(e.target.value)}>
                    <option value="1920x1080x280">1920 × 1080, 280 DPI (Tablet)</option>
                    <option value="1280x720x240">1280 × 720, 240 DPI (Fast Multi-Instance)</option>
                    <option value="1080x1920x420">1080 × 1920, 420 DPI (Phone Portrait)</option>
                    <option value="2560x1440x320">2560 × 1440, 320 DPI (QHD Gaming)</option>
                  </select>
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">FPS Cap & Frame Pacing</div>
                    <div className="setting-row-desc">Target display frame rate (15 FPS recommended for AFK)</div>
                  </div>
                  <select value={fpsLimit} onChange={(e) => setFpsLimit(Number(e.target.value))}>
                    <option value={15}>15 FPS (AFK Power Saver)</option>
                    <option value={30}>30 FPS (Eco)</option>
                    <option value={60}>60 FPS (Standard)</option>
                    <option value={90}>90 FPS (High Refresh)</option>
                    <option value={120}>120 FPS (Competitive)</option>
                    <option value={240}>240 FPS (Uncapped)</option>
                  </select>
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Headless AFK Mode (-no-window)</div>
                    <div className="setting-row-desc">Run without host display window for unattended multi-instance farming</div>
                  </div>
                  <input type="checkbox" checked={headless} onChange={(e) => setHeadless(e.target.checked)} />
                </div>
              </>
            )}

            {tab === 'sound' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Virtual Audio Hardware</div>
                    <div className="setting-row-desc">Disable system sound in multi-instance/AFK mode to reduce host CPU overhead</div>
                  </div>
                  <label className="row">
                    <input type="checkbox" checked={audioEnabled} onChange={(e) => setAudioEnabled(e.target.checked)} />
                    <span>{audioEnabled ? 'Enabled' : 'Disabled (-no-audio)'}</span>
                  </label>
                </div>
              </>
            )}

            {tab === 'network' && (
              <div className="setting-row">
                <div>
                  <div className="setting-row-title">Zero-Driver User-Mode NAT (Secure Default)</div>
                  <div className="setting-row-desc">Requires no kernel NDIS bridge driver. ADB bound strictly to {c.network.adb_bind_address}:{c.network.adb_host_port}.</div>
                </div>
                <span className="pill ok">Loopback Isolated</span>
              </div>
            )}

            {tab === 'model' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Device Profile Preset</div>
                    <div className="setting-row-desc">Reported manufacturer and model for legitimate compatibility testing</div>
                  </div>
                  <select onChange={(e) => {
                    const p = MODEL_PRESETS.find((x) => x.label === e.target.value);
                    if (p) { setManufacturer(p.mfg); setModel(p.model); }
                  }} defaultValue="">
                    <option value="" disabled>Choose preset…</option>
                    {MODEL_PRESETS.map((p) => <option key={p.label} value={p.label}>{p.label}</option>)}
                  </select>
                </div>
                <div className="setting-row">
                  <div className="setting-row-title">Manufacturer / Model</div>
                  <div className="row">
                    <input value={manufacturer} onChange={(e) => setManufacturer(e.target.value)} style={{ width: 120 }} />
                    <input value={model} onChange={(e) => setModel(e.target.value)} style={{ width: 150 }} />
                  </div>
                </div>
              </>
            )}

            {tab === 'developer' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Enable Root Access</div>
                    <div className="setting-row-desc">Disabled by default for security. Enable only for authorized dev/testing.</div>
                  </div>
                  <input type="checkbox" checked={rootEnabled} onChange={(e) => setRootEnabled(e.target.checked)} />
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">ADB Debug Endpoint</div>
                    <div className="setting-row-desc">Localhost loopback only — never exposed to WAN</div>
                  </div>
                  <span className="pill accent">{c.network.adb_bind_address}:{c.network.adb_host_port}</span>
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Disk Sharing Architecture</div>
                    <div className="setting-row-desc">Read-only shared Android base image + per-instance CoW overlay ({diskGb} GB)</div>
                  </div>
                  <input type="number" min={2} max={128} value={diskGb} onChange={(e) => setDiskGb(Number(e.target.value))} style={{ width: 78 }} />
                </div>
              </>
            )}

            {tab === 'others' && (
              <div className="setting-row">
                <div>
                  <div className="setting-row-title">Instance Name</div>
                  <div className="setting-row-desc">Display name shown in Mission Control and AetherLink mobile</div>
                </div>
                <input value={name} onChange={(e) => setName(e.target.value)} />
              </div>
            )}
          </div>
        </div>
        <div className="modal-footer">
          <button onClick={onClose}>Cancel</button>
          <button className="primary" disabled={saving} onClick={handleSave}>
            {saving ? 'Saving…' : 'Save Settings'}
          </button>
        </div>
      </div>
    </div>
  );
};
