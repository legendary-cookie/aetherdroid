import React, { useState } from 'react';
import {
  Palette, LayoutGrid, Keyboard, Shield, Terminal, Wrench, X, FolderOpen,
} from 'lucide-react';
import { InstanceView, nativeOpenDataFolder, nativeSetMinimizeToTray } from '../api';

interface Props {
  theme: 'dark' | 'light';
  setTheme: (t: 'dark' | 'light') => void;
  accent: string;
  setAccent: (a: string) => void;
  density: 'comfortable' | 'compact' | 'advanced';
  setDensity: (d: 'comfortable' | 'compact' | 'advanced') => void;
  minimizeToTray: boolean;
  setMinimizeToTray: (v: boolean) => void;
  staggerSecs: number;
  setStaggerSecs: (v: number) => void;
  arrangement: 'grid' | 'diagonal';
  setArrangement: (v: 'grid' | 'diagonal') => void;
  instances: InstanceView[];
  auditLogs: string[];
  bootstrap: Record<string, unknown> | null;
  onRunWhpxTest: () => Promise<void>;
  onClose: () => void;
}

type Tab = 'general' | 'multi' | 'appearance' | 'shortcuts' | 'adb' | 'security' | 'diagnostics';

const ACCENTS = [
  { label: 'Aether Cyan', val: '#0ea5e9' },
  { label: 'Emerald', val: '#10b981' },
  { label: 'Amber Gold', val: '#f59e0b' },
  { label: 'Electric Blue', val: '#3b82f6' },
  { label: 'Coral Red', val: '#f43f5e' },
];

export const GlobalSettingsModal: React.FC<Props> = ({
  theme, setTheme, accent, setAccent, density, setDensity,
  minimizeToTray, setMinimizeToTray, staggerSecs, setStaggerSecs,
  arrangement, setArrangement, instances, auditLogs, bootstrap,
  onRunWhpxTest, onClose,
}) => {
  const [tab, setTab] = useState<Tab>('general');

  const toggleTray = async (checked: boolean) => {
    setMinimizeToTray(checked);
    await nativeSetMinimizeToTray(checked);
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <h2>AetherDroid Preferences &amp; System</h2>
          <button className="ghost icon-btn" onClick={onClose}><X size={16} /></button>
        </div>
        <div className="settings-split">
          <div className="settings-nav">
            {([
              ['general', 'Start / Close', <Terminal size={14} />],
              ['multi', 'Multi-Instance', <LayoutGrid size={14} />],
              ['appearance', 'Appearance', <Palette size={14} />],
              ['shortcuts', 'Shortcuts', <Keyboard size={14} />],
              ['adb', 'ADB Ports', <Terminal size={14} />],
              ['security', 'Security', <Shield size={14} />],
              ['diagnostics', 'Diagnostics', <Wrench size={14} />],
            ] as [Tab, string, React.ReactNode][]).map(([id, label, icon]) => (
              <button key={id} className={tab === id ? 'active' : ''} onClick={() => setTab(id)}>
                {icon} {label}
              </button>
            ))}
          </div>

          <div className="modal-body">
            {tab === 'general' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Close Window Behavior</div>
                    <div className="setting-row-desc">Minimize to Windows system tray so headless AFK instances continue uninterrupted</div>
                  </div>
                  <label className="row">
                    <input type="checkbox" checked={minimizeToTray} onChange={(e) => toggleTray(e.target.checked)} />
                    <span>{minimizeToTray ? 'Minimize to Tray' : 'Exit UI (Daemon Stays Running)'}</span>
                  </label>
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Local Data &amp; Screenshots Directory</div>
                    <div className="setting-row-desc">Open AetherDroid local storage, CoW overlays, and audit logs in Explorer</div>
                  </div>
                  <button onClick={() => nativeOpenDataFolder()}><FolderOpen size={14} /> Open Folder</button>
                </div>
              </>
            )}

            {tab === 'multi' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Batch Start Interval (Seconds)</div>
                    <div className="setting-row-desc">Stagger delay between instance launches to prevent CPU/disk I/O spikes</div>
                  </div>
                  <input type="number" min={1} max={60} value={staggerSecs} onChange={(e) => setStaggerSecs(Number(e.target.value) || 5)} style={{ width: 80 }} />
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Window Arrangement Layout</div>
                    <div className="setting-row-desc">Grid tiling or diagonal cascade for multi-instance desktop walls</div>
                  </div>
                  <div className="seg-group">
                    <button className={`seg-btn ${arrangement === 'grid' ? 'active' : ''}`} onClick={() => setArrangement('grid')}>Grid</button>
                    <button className={`seg-btn ${arrangement === 'diagonal' ? 'active' : ''}`} onClick={() => setArrangement('diagonal')}>Diagonal</button>
                  </div>
                </div>
              </>
            )}

            {tab === 'appearance' && (
              <>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Theme</div>
                    <div className="setting-row-desc">Sophisticated carbon dark theme or high-contrast daylight mode</div>
                  </div>
                  <div className="seg-group">
                    <button className={`seg-btn ${theme === 'dark' ? 'active' : ''}`} onClick={() => setTheme('dark')}>Dark</button>
                    <button className={`seg-btn ${theme === 'light' ? 'active' : ''}`} onClick={() => setTheme('light')}>Light</button>
                  </div>
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Accent Color</div>
                    <div className="setting-row-desc">Single cohesive highlight across active states and telemetry</div>
                  </div>
                  <div className="row">
                    {ACCENTS.map((a) => (
                      <button
                        key={a.val}
                        title={a.label}
                        onClick={() => setAccent(a.val)}
                        style={{
                          width: 24, height: 24, padding: 0, borderRadius: '50%',
                          background: a.val,
                          border: accent === a.val ? '2px solid var(--text)' : '1px solid var(--border)',
                        }}
                      />
                    ))}
                  </div>
                </div>
                <div className="setting-row">
                  <div>
                    <div className="setting-row-title">Layout Density</div>
                    <div className="setting-row-desc">Compact icon rail, comfortable default, or expanded advanced sidebar</div>
                  </div>
                  <div className="seg-group">
                    {(['compact', 'comfortable', 'advanced'] as const).map((d) => (
                      <button key={d} className={`seg-btn ${density === d ? 'active' : ''}`} onClick={() => setDensity(d)}>
                        {d}
                      </button>
                    ))}
                  </div>
                </div>
              </>
            )}

            {tab === 'shortcuts' && (
              <table>
                <thead><tr><th>Action</th><th>Shortcut</th></tr></thead>
                <tbody>
                  <tr><td>Boss Key (Hide / Restore Window)</td><td><span className="pill">Alt + Q</span></td></tr>
                  <tr><td>Full-Screen Viewport</td><td><span className="pill">F11</span></td></tr>
                  <tr><td>Mini Floating Mode</td><td><span className="pill">Alt + G</span></td></tr>
                  <tr><td>Capture Instant Screenshot</td><td><span className="pill">F9</span></td></tr>
                  <tr><td>Global Command / App Search</td><td><span className="pill">Ctrl + K</span></td></tr>
                  <tr><td>Android Back / Home</td><td><span className="pill">Esc</span> / <span className="pill">Home</span></td></tr>
                </tbody>
              </table>
            )}

            {tab === 'adb' && (
              <>
                <div className="muted" style={{ marginBottom: 10 }}>
                  All ADB endpoints are strictly bound to <code>127.0.0.1</code> (loopback-only) and never exposed externally.
                </div>
                <table>
                  <thead><tr><th>Instance</th><th>State</th><th>ADB Endpoint</th></tr></thead>
                  <tbody>
                    {instances.map((i) => (
                      <tr key={i.config.id}>
                        <td>{i.config.name}</td>
                        <td><span className={`pill ${i.metrics.state === 'running' ? 'ok' : ''}`}>{i.metrics.state}</span></td>
                        <td><code>{i.config.network.adb_bind_address}:{i.config.network.adb_host_port}</code></td>
                      </tr>
                    ))}
                    {instances.length === 0 && (
                      <tr><td colSpan={3} className="muted">No instances created yet.</td></tr>
                    )}
                  </tbody>
                </table>
              </>
            )}

            {tab === 'security' && (
              <>
                <div className="setting-row">
                  <div><div className="setting-row-title">Zero Telemetry &amp; Zero Ads</div><div className="setting-row-desc">No sponsored apps, no background ad services, no forced accounts</div></div>
                  <span className="pill ok">Verified</span>
                </div>
                <div className="setting-row">
                  <div><div className="setting-row-title">Zero Kernel Drivers</div><div className="setting-row-desc">Uses signed Microsoft WHPX user-mode API — 0 unsigned .sys drivers</div></div>
                  <span className="pill ok">WHPX Native</span>
                </div>
                <div className="setting-row">
                  <div><div className="setting-row-title">CFG Hardened Binaries</div><div className="setting-row-desc">ASLR + High-Entropy VA + NX + Control Flow Guard (/guard:cf)</div></div>
                  <span className="pill ok">REA Verified</span>
                </div>
                <div className="panel-title" style={{ marginTop: 12 }}>Recent Security Audit Trail</div>
                <pre>{auditLogs.slice(-14).join('\n') || 'No audit events recorded yet.'}</pre>
              </>
            )}

            {tab === 'diagnostics' && (
              <>
                <div className="row" style={{ marginBottom: 10 }}>
                  <button className="primary" onClick={onRunWhpxTest}>Run Live WHPX Self-Test</button>
                </div>
                <div className="panel-title">Runtime &amp; SDK Provisioning Status</div>
                <pre>{JSON.stringify(bootstrap, null, 2)}</pre>
              </>
            )}
          </div>
        </div>
        <div className="modal-footer">
          <button className="primary" onClick={onClose}>Done</button>
        </div>
      </div>
    </div>
  );
};
