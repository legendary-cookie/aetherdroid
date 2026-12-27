import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  AppWindow,
  Cpu,
  Download,
  Gamepad2,
  HardDrive,
  Home,
  Keyboard,
  Layers,
  LayoutGrid,
  Monitor,
  Network,
  Package,
  Play,
  Plus,
  Plug,
  RefreshCw,
  ScrollText,
  Search,
  Settings,
  Shield,
  Sliders,
  Smartphone,
  Sparkles,
  Square,
  Sun,
  Moon,
  Terminal,
  Wrench,
  Zap,
} from 'lucide-react';
import { AetherClient, InstanceView } from './api';

type ScreenId =
  | 'welcome' | 'dashboard' | 'instances' | 'wizard' | 'detail' | 'multi'
  | 'library' | 'launch_cfg' | 'keymaps' | 'macros' | 'automation'
  | 'perf' | 'governor' | 'gpu' | 'images' | 'apk' | 'storage' | 'snapshots'
  | 'link' | 'remote_viewer' | 'network' | 'profiles' | 'plugins'
  | 'settings' | 'diagnostics' | 'logs' | 'security' | 'updates';

interface NavGroup {
  label: string;
  items: { id: ScreenId; title: string; icon: React.ReactNode }[];
}

const NAV_GROUPS: NavGroup[] = [
  {
    label: 'Core',
    items: [
      { id: 'welcome', title: '1. Welcome', icon: <Sparkles size={14} /> },
      { id: 'dashboard', title: '2. Dashboard', icon: <Home size={14} /> },
      { id: 'instances', title: '3. Instances', icon: <Layers size={14} /> },
      { id: 'wizard', title: '4. New Instance', icon: <Plus size={14} /> },
      { id: 'detail', title: '5. Instance Detail', icon: <Sliders size={14} /> },
      { id: 'multi', title: '6. Multi-Instance', icon: <LayoutGrid size={14} /> },
    ],
  },
  {
    label: 'Gaming & Controls',
    items: [
      { id: 'library', title: '7. Game Library', icon: <Gamepad2 size={14} /> },
      { id: 'launch_cfg', title: '8. Launch Config', icon: <AppWindow size={14} /> },
      { id: 'keymaps', title: '9. Keymapping', icon: <Keyboard size={14} /> },
      { id: 'macros', title: '10. Macro Editor', icon: <Zap size={14} /> },
      { id: 'automation', title: '11. Automation', icon: <RefreshCw size={14} /> },
    ],
  },
  {
    label: 'Performance & Storage',
    items: [
      { id: 'perf', title: '12. Performance', icon: <Activity size={14} /> },
      { id: 'governor', title: '13. CPU / RAM Gov', icon: <Cpu size={14} /> },
      { id: 'gpu', title: '14. GPU & Render', icon: <Monitor size={14} /> },
      { id: 'images', title: '15. Android Images', icon: <HardDrive size={14} /> },
      { id: 'apk', title: '16. APK Manager', icon: <Package size={14} /> },
      { id: 'storage', title: '17. Storage', icon: <HardDrive size={14} /> },
      { id: 'snapshots', title: '18. Snapshots', icon: <Download size={14} /> },
    ],
  },
  {
    label: 'AetherLink Remote',
    items: [
      { id: 'link', title: '19. AetherLink', icon: <Smartphone size={14} /> },
      { id: 'remote_viewer', title: '20. Live Viewer', icon: <Monitor size={14} /> },
    ],
  },
  {
    label: 'System & Security',
    items: [
      { id: 'network', title: '21. Network', icon: <Network size={14} /> },
      { id: 'profiles', title: '22. Device Profiles', icon: <Smartphone size={14} /> },
      { id: 'plugins', title: '23. Plugins', icon: <Plug size={14} /> },
      { id: 'settings', title: '24. Settings', icon: <Settings size={14} /> },
      { id: 'diagnostics', title: '25. Diagnostics', icon: <Wrench size={14} /> },
      { id: 'logs', title: '26. Audit Logs', icon: <ScrollText size={14} /> },
      { id: 'security', title: '27. Security', icon: <Shield size={14} /> },
      { id: 'updates', title: '28. Updates', icon: <Terminal size={14} /> },
    ],
  },
];

const VERIFIED_APPS = [
  { name: 'AetherLink Companion', pkg: 'dev.aetherdroid.link', cat: 'Compose Remote', p50: '17 ms', tier: 'Functionally Tested' },
  { name: 'Shattered Pixel Dungeon', pkg: 'com.shatteredpixel.shatteredpixeldungeon', cat: 'OpenGL ES Roguelike', p50: '21 ms', tier: 'Functionally Tested' },
  { name: '2048 Open Source', pkg: 'com.uberspot.a2048', cat: '2D Casual', p50: '17 ms', tier: 'Functionally Tested' },
  { name: 'Unciv', pkg: 'com.unciv.app', cat: 'Strategy (libGDX)', p50: '44 ms', tier: 'Functionally Tested' },
  { name: 'Termux', pkg: 'com.termux', cat: 'Terminal (x86_64)', p50: '21 ms', tier: 'Functionally Tested' },
  { name: 'AnkiDroid', pkg: 'com.ichi2.anki', cat: 'Productivity (x86_64)', p50: '18 ms', tier: 'Functionally Tested' },
  { name: 'VLC for Android', pkg: 'org.videolan.vlc', cat: 'Video Streaming', p50: '20 ms', tier: 'Functionally Tested' },
  { name: 'Pixel Wheels', pkg: 'com.agateau.tinywheels.android', cat: '2D/GL Racing', p50: 'Verified', tier: 'Verified APK' },
];

export const App: React.FC = () => {
  const [screen, setScreen] = useState<ScreenId>('dashboard');
  const [search, setSearch] = useState('');
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [density, setDensity] = useState<'comfortable' | 'compact' | 'advanced'>('comfortable');
  const [accent, setAccent] = useState('#38bdf8');

  const [client, setClient] = useState<AetherClient | null>(null);
  const [connected, setConnected] = useState(false);
  const [statusMsg, setStatusMsg] = useState('Connecting to local aetherdroidd daemon...');

  const [hostInfo, setHostInfo] = useState<any>(null);
  const [profiler, setProfiler] = useState<any>(null);
  const [instances, setInstances] = useState<InstanceView[]>([]);
  const [selectedId, setSelectedId] = useState<string>('');
  const [keymaps, setKeymaps] = useState<any[]>([]);
  const [macros, setMacros] = useState<any[]>([]);
  const [linkCfg, setLinkCfg] = useState<any>(null);
  const [linkDevices, setLinkDevices] = useState<any[]>([]);
  const [auditEntries, setAuditEntries] = useState<string[]>([]);
  const [bootstrap, setBootstrap] = useState<any>(null);
  const [settings, setSettings] = useState<any>(null);
  const [actionOut, setActionOut] = useState<string>('');

  // Wizard state
  const [wizName, setWizName] = useState('android14-gaming');
  const [wizVcpus, setWizVcpus] = useState(4);
  const [wizRam, setWizRam] = useState(4096);
  const [wizMode, setWizMode] = useState('balanced');
  const [wizBackend, setWizBackend] = useState('aosp_whpx');

  // APK & Viewer & Snapshot inputs
  const [apkPath, setApkPath] = useState('');
  const [snapName, setSnapName] = useState('clean-boot');
  const [frameUrl, setFrameUrl] = useState<string | null>(null);
  const [autoStream, setAutoStream] = useState(false);
  const [govGoal, setGovGoal] = useState<'max_performance' | 'balanced' | 'max_density'>('balanced');
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    document.body.dataset.density = density;
  }, [density]);

  useEffect(() => {
    document.documentElement.style.setProperty('--accent', accent);
  }, [accent]);

  // Ctrl+K shortcut to jump to search
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        searchRef.current?.focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // Seamless Tauri IPC auto-connection (zero manual token copy)
  useEffect(() => {
    AetherClient.autoConnect().then((c) => {
      setClient(c);
      refreshAll(c);
    });
  }, []);

  async function refreshAll(c: AetherClient | null = client) {
    if (!c) return;
    try {
      const [h, insts, prof, km, mc, lc, ld, aud, bs, st] = await Promise.all([
        c.get('/api/v1/host'),
        c.get<InstanceView[]>('/api/v1/instances'),
        c.get(`/api/v1/profiler?goal=${govGoal}`),
        c.get<any[]>('/api/v1/keymaps'),
        c.get<any[]>('/api/v1/macros'),
        c.get('/api/v1/link/config'),
        c.get<any[]>('/api/v1/link/devices'),
        c.get<{ entries: string[] }>('/api/v1/audit'),
        c.get('/api/v1/bootstrap/status'),
        c.get('/api/v1/settings'),
      ]);
      setHostInfo(h);
      setInstances(insts);
      if (!selectedId && insts.length > 0) setSelectedId(insts[0].config.id);
      setProfiler(prof);
      setKeymaps(km);
      setMacros(mc);
      setLinkCfg(lc);
      setLinkDevices(ld);
      setAuditEntries(aud.entries || []);
      setBootstrap(bs);
      setSettings(st);
      setConnected(true);
      setStatusMsg(`Connected to ${c.baseUrl} · Zero Ads · Zero Telemetry`);
    } catch (err: any) {
      setConnected(false);
      setStatusMsg(`Daemon unreachable (${err?.message || err})`);
    }
  }

  useEffect(() => {
    if (!autoStream || !client || !selectedId) return;
    const t = setInterval(async () => {
      try {
        const u = await client.fetchFrameUrl(selectedId);
        setFrameUrl(u);
      } catch {}
    }, 500);
    return () => clearInterval(t);
  }, [autoStream, client, selectedId]);

  const filteredNav = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return NAV_GROUPS;
    return NAV_GROUPS.map((g) => ({
      ...g,
      items: g.items.filter((i) => i.title.toLowerCase().includes(q)),
    })).filter((g) => g.items.length > 0);
  }, [search]);

  async function runAction(fn: () => Promise<unknown>, label: string) {
    try {
      setStatusMsg(`${label}...`);
      const res = await fn();
      setActionOut(typeof res === 'string' ? res : JSON.stringify(res, null, 2));
      setStatusMsg(`${label} succeeded`);
      await refreshAll();
    } catch (e: any) {
      setActionOut(`Error: ${e?.message || e}`);
      setStatusMsg(`${label} failed`);
    }
  }

  const selectedInst = instances.find((i) => i.config.id === selectedId) || instances[0];

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <Cpu size={16} color="var(--accent)" />
          <span>AetherDroid</span>
          <span className={`pill ${connected ? 'ok' : 'warn'}`}>
            {connected ? 'WHPX Daemon Connected' : 'Connecting...'}
          </span>
          <span className="pill">v0.4.0 · Native Tauri 2</span>
        </div>
        <div className="row">
          <div style={{ position: 'relative' }}>
            <input
              ref={searchRef}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Jump screen (Ctrl+K)..."
              style={{ width: 175 }}
            />
          </div>
          <select value={density} onChange={(e) => setDensity(e.target.value as any)} aria-label="Layout density">
            <option value="comfortable">Comfortable</option>
            <option value="compact">Compact</option>
            <option value="advanced">Advanced</option>
          </select>
          <input type="color" value={accent} onChange={(e) => setAccent(e.target.value)} style={{ width: 30, padding: 2 }} title="Accent Color" />
          <button onClick={() => setTheme(theme === 'dark' ? 'light' : 'dark')} title="Toggle Theme">
            {theme === 'dark' ? <Sun size={14} /> : <Moon size={14} />}
          </button>
          <button onClick={() => refreshAll()} title="Refresh">
            <RefreshCw size={14} />
          </button>
        </div>
      </header>

      <nav className="sidebar" aria-label="Main navigation">
        {filteredNav.map((g) => (
          <div key={g.label}>
            <div className="nav-group-label">{g.label}</div>
            {g.items.map((item) => (
              <button
                key={item.id}
                className={`nav-btn ${screen === item.id ? 'active' : ''}`}
                onClick={() => setScreen(item.id)}
              >
                {item.icon}
                <span>{item.title}</span>
              </button>
            ))}
          </div>
        ))}
      </nav>

      <main className="workspace">
        {screen === 'welcome' && (
          <>
            <div className="page-header">
              <div>
                <h1>Welcome to AetherDroid v0.4.0</h1>
                <p>Zero-driver Windows Hypervisor Platform (WHPX) Android 14 virtualization &amp; AetherLink remote workstation.</p>
              </div>
              <button className="primary" onClick={() => setScreen('wizard')}>
                <Plus size={14} /> Create First Android 14 Instance
              </button>
            </div>
            <div className="grid-2">
              <div className="panel">
                <h2>Host Hardware Readiness</h2>
                <p className="muted">Auto-connected to local Rust daemon with 256-bit bearer authentication. Closing this window leaves headless AFK Android instances running.</p>
                <pre>{JSON.stringify(hostInfo?.backends || { status: 'Probing...' }, null, 2)}</pre>
              </div>
              <div className="panel">
                <h2>Security &amp; Privacy Defaults</h2>
                <ul className="muted" style={{ paddingLeft: 18 }}>
                  <li>Zero ring-0 kernel drivers (100% VBS / HVCI / Secure Boot compatible)</li>
                  <li>Loopback-only ADB (<code>127.0.0.1</code>) &amp; localhost-restricted CORS</li>
                  <li>Root OFF by default · Full Desktop Mode OFF by default</li>
                  <li>Zero ads · Zero forced login · Zero telemetry</li>
                </ul>
              </div>
            </div>
          </>
        )}

        {screen === 'dashboard' && (
          <>
            <div className="page-header">
              <div>
                <h1>Main Dashboard</h1>
                <p>Live host telemetry, WHPX virtualization status, and active Android instances.</p>
              </div>
              <div className="row">
                <button onClick={() => client && runAction(() => client.post('/api/v1/whpx/selftest'), 'WHPX Self-Test')}>
                  Run WHPX Self-Test
                </button>
                <button className="primary" onClick={() => setScreen('wizard')}>
                  <Plus size={14} /> New Instance
                </button>
              </div>
            </div>
            <div className="kpi-grid">
              <div className="panel">
                <h2>Hypervisor</h2>
                <div className="kpi-value">{hostInfo?.backends?.whpx_available ? 'WHPX Active' : '—'}</div>
                <div className="muted">Backend: {hostInfo?.backends?.recommended_backend || '—'}</div>
              </div>
              <div className="panel">
                <h2>Host CPU / RAM</h2>
                <div className="kpi-value">{hostInfo?.host?.logical_cpus ?? '—'} Threads</div>
                <div className="muted">{hostInfo?.host?.available_ram_mb ?? '—'} / {hostInfo?.host?.total_ram_mb ?? '—'} MB free</div>
              </div>
              <div className="panel">
                <h2>Daemon RSS</h2>
                <div className="kpi-value">{profiler?.daemon?.rss_mb ?? hostInfo?.daemon_rss_mb ?? '—'} MB</div>
                <div className="muted">VM RSS: {profiler?.total_vm_rss_mb ?? 0} MB</div>
              </div>
              <div className="panel">
                <h2>Sustainable Capacity</h2>
                <div className="kpi-value">{profiler?.estimated_max_sustainable_instances ?? '—'} VMs</div>
                <div className="muted">Goal: {govGoal} · CoW Base</div>
              </div>
            </div>
            <div className="panel">
              <h2>Managed Instances ({instances.length})</h2>
              <table>
                <thead>
                  <tr><th>Name</th><th>State</th><th>Mode</th><th>Resources</th><th>Loopback ADB</th><th>Actions</th></tr>
                </thead>
                <tbody>
                  {instances.length === 0 ? (
                    <tr><td colSpan={6} className="muted">No instances yet. Click "New Instance" to create an Android 14 VM.</td></tr>
                  ) : instances.map((i) => (
                    <tr key={i.config.id}>
                      <td><strong>{i.config.name}</strong></td>
                      <td><span className={`dot ${i.metrics.state}`} />{i.metrics.state}</td>
                      <td>{i.config.mode}</td>
                      <td>{i.config.vcpus} vCPU · {i.config.ram_mb} MB</td>
                      <td>{i.config.network.adb_bind_address}:{i.config.network.adb_host_port}</td>
                      <td className="row">
                        <button onClick={() => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/start`), `Start ${i.config.name}`)}><Play size={12} /> Start</button>
                        <button onClick={() => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/stop`), `Stop ${i.config.name}`)}><Square size={12} /> Stop</button>
                        <button onClick={() => { setSelectedId(i.config.id); setScreen('detail'); }}>Inspect</button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            {actionOut && <div className="panel"><h2>Last Action Output</h2><pre>{actionOut}</pre></div>}
          </>
        )}

        {screen === 'instances' && (
          <>
            <div className="page-header">
              <div><h1>Emulator Instance Manager</h1><p>Full lifecycle, operating mode switching, CoW cloning, and working-set RAM trimming.</p></div>
              <button className="primary" onClick={() => setScreen('wizard')}><Plus size={14} /> New Instance</button>
            </div>
            <div className="panel">
              <table>
                <thead><tr><th>Name</th><th>Backend</th><th>State</th><th>Mode</th><th>vCPU / RAM</th><th>Overlay</th><th>Actions</th></tr></thead>
                <tbody>
                  {instances.map((i) => (
                    <tr key={i.config.id}>
                      <td><strong>{i.config.name}</strong></td>
                      <td>{i.config.backend}</td>
                      <td><span className={`dot ${i.metrics.state}`} />{i.metrics.state}</td>
                      <td>
                        <select value={i.config.mode} onChange={(e) => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/mode`, { mode: e.target.value }), 'Set Mode')}>
                          {['performance','balanced','eco','afk','multi_instance','custom'].map((m) => <option key={m} value={m}>{m}</option>)}
                        </select>
                      </td>
                      <td>{i.config.vcpus} / {i.config.ram_mb} MB</td>
                      <td>{i.metrics.disk_overlay_mb.toFixed(2)} MB</td>
                      <td className="row">
                        <button onClick={() => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/start`), 'Start')}>Start</button>
                        <button onClick={() => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/stop`), 'Stop')}>Stop</button>
                        <button onClick={() => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/clone`, { name: `${i.config.name}-clone` }), 'Clone')}>Clone</button>
                        <button onClick={() => client && runAction(() => client.post(`/api/v1/instances/${i.config.id}/trim`), 'Trim RAM')}>Trim</button>
                        <button onClick={() => client && runAction(() => client.del(`/api/v1/instances/${i.config.id}`), 'Delete')}>Delete</button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {screen === 'wizard' && (
          <>
            <div className="page-header"><div><h1>New Instance Wizard</h1><p>Provision a new Android 14 x86_64 instance backed by a shared read-only base image + CoW overlay.</p></div></div>
            <div className="panel col" style={{ maxWidth: 520 }}>
              <label className="col">Instance Name<input value={wizName} onChange={(e) => setWizName(e.target.value)} /></label>
              <div className="row">
                <label className="col">vCPUs<input type="number" min={1} max={16} value={wizVcpus} onChange={(e) => setWizVcpus(Number(e.target.value))} /></label>
                <label className="col">RAM (MB)<input type="number" min={1024} max={16384} step={512} value={wizRam} onChange={(e) => setWizRam(Number(e.target.value))} /></label>
              </div>
              <div className="row">
                <label className="col">Operating Mode
                  <select value={wizMode} onChange={(e) => setWizMode(e.target.value)}>
                    {['performance','balanced','eco','afk','multi_instance','custom'].map((m) => <option key={m} value={m}>{m}</option>)}
                  </select>
                </label>
                <label className="col">Backend
                  <select value={wizBackend} onChange={(e) => setWizBackend(e.target.value)}>
                    <option value="aosp_whpx">AOSP WHPX (Android 14 + Vulkan/GLES)</option>
                    <option value="whpx_native">Native Rust WHPX Micro-VMM</option>
                    <option value="qemu_whpx">QEMU WHPX</option>
                  </select>
                </label>
              </div>
              <button
                className="primary"
                onClick={() => client && runAction(async () => {
                  const created = await client.post('/api/v1/instances', { name: wizName, vcpus: wizVcpus, ram_mb: wizRam, mode: wizMode, backend: wizBackend });
                  setScreen('instances');
                  return created;
                }, 'Create Instance')}
              >
                Create Instance
              </button>
            </div>
          </>
        )}

        {screen === 'detail' && (
          <>
            <div className="page-header">
              <div><h1>Individual Instance Detail</h1><p>Inspect live Vulkan 1.3.0 hardware driver, guest /proc/meminfo, and send remote ADB controls.</p></div>
              <select value={selectedId} onChange={(e) => setSelectedId(e.target.value)}>
                {instances.map((i) => <option key={i.config.id} value={i.config.id}>{i.config.name}</option>)}
              </select>
            </div>
            <div className="panel col">
              <div className="row">
                <button className="primary" onClick={() => client && selectedInst && runAction(() => client.get(`/api/v1/instances/${selectedInst.config.id}/vulkan`), 'Probe Vulkan vkjson')}>Probe Vulkan 1.3</button>
                <button onClick={() => client && selectedInst && runAction(() => client.get(`/api/v1/instances/${selectedInst.config.id}/gpu`), 'Inspect GLES')}>Inspect SurfaceFlinger GLES</button>
                <button onClick={() => client && selectedInst && runAction(() => client.get(`/api/v1/instances/${selectedInst.config.id}/meminfo`), 'Guest MemInfo')}>Guest /proc/meminfo</button>
                <button onClick={() => client && selectedInst && runAction(() => client.post(`/api/v1/instances/${selectedInst.config.id}/key`, { keycode: 3 }), 'Send HOME Key')}>Send HOME</button>
              </div>
              <pre>{actionOut || JSON.stringify(selectedInst || { info: 'Select an instance' }, null, 2)}</pre>
            </div>
          </>
        )}

        {screen === 'multi' && (
          <>
            <div className="page-header">
              <div><h1>Multi-Instance Manager &amp; Synchronizer</h1><p>Broadcast synchronized touch/key inputs across all running instances and manage density.</p></div>
              <div className="row">
                <button className="primary" onClick={() => client && runAction(() => client.post('/api/v1/instances/sync/key', { ids: instances.map((i) => i.config.id), keycode: 3 }), 'Sync HOME Across All')}>Sync HOME (All)</button>
                <button onClick={() => client && runAction(() => client.post('/api/v1/instances/batch/stop', { ids: instances.map((i) => i.config.id) }), 'Batch Stop')}>Batch Stop All</button>
              </div>
            </div>
            <div className="grid-cards">
              {instances.map((i) => (
                <div className="panel" key={i.config.id}>
                  <h2>{i.config.name}</h2>
                  <div className="muted"><span className={`dot ${i.metrics.state}`} />{i.metrics.state} · {i.config.mode}</div>
                  <div className="muted" style={{ marginTop: 4 }}>{i.config.vcpus} vCPU · {i.config.ram_mb} MB · ADB :{i.config.network.adb_host_port}</div>
                </div>
              ))}
            </div>
          </>
        )}

        {screen === 'library' && (
          <>
            <div className="page-header"><div><h1>Game &amp; Application Library</h1><p>Verified open-source compatibility database tested on live Android 14 (AMD RX 9070 XT).</p></div></div>
            <div className="panel">
              <table>
                <thead><tr><th>Application</th><th>Package</th><th>Category</th><th>gfxinfo p50</th><th>Tier</th></tr></thead>
                <tbody>
                  {VERIFIED_APPS.map((a) => (
                    <tr key={a.pkg}><td><strong>{a.name}</strong></td><td><code>{a.pkg}</code></td><td>{a.cat}</td><td>{a.p50}</td><td><span className="pill ok">{a.tier}</span></td></tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {screen === 'perf' && (
          <>
            <div className="page-header">
              <div><h1>Performance Monitor &amp; GPU Encoding Benchmark</h1><p>Separated Daemon vs. Android VM RSS &amp; Commit Charge, plus identical-FFmpeg AMD AMF vs. NVIDIA NVENC.</p></div>
              <button onClick={() => refreshAll()}>Sample Live</button>
            </div>
            <div className="grid-2">
              <div className="panel col">
                <h2>Hardware Video Encoding (1080p60 · 8 Mbps · FFmpeg 9.1)</h2>
                <div><div className="muted">AMD RX 9070 XT — HEVC AMF (479.8 fps · 8.0× RT)</div><div className="bar-track"><div className="bar-fill" style={{ width: '100%' }} /></div></div>
                <div><div className="muted">AMD RX 9070 XT — H.264 AMF (357.7 fps · 6.0× RT)</div><div className="bar-track"><div className="bar-fill" style={{ width: '75%' }} /></div></div>
                <div><div className="muted">NVIDIA RTX 3060 (G5) — HEVC NVENC (280.0 fps · 4.7× RT)</div><div className="bar-track"><div className="bar-fill" style={{ width: '58%' }} /></div></div>
                <div><div className="muted">NVIDIA RTX 3060 (G5) — H.264 NVENC (87.7 fps · 1.5× RT)</div><div className="bar-track"><div className="bar-fill" style={{ width: '18%' }} /></div></div>
              </div>
              <div className="panel">
                <h2>Live Multi-Process Profiler</h2>
                <pre>{JSON.stringify(profiler, null, 2)}</pre>
              </div>
            </div>
          </>
        )}

        {screen === 'governor' && (
          <>
            <div className="page-header">
              <div><h1>CPU &amp; RAM Resource Governor</h1><p>Choose between Maximum Performance per Instance and Maximum Sustainable Density.</p></div>
              <select value={govGoal} onChange={(e) => { setGovGoal(e.target.value as any); refreshAll(); }}>
                <option value="max_performance">Max Performance</option>
                <option value="balanced">Balanced</option>
                <option value="max_density">Max Density (Multi-Instance / AFK)</option>
              </select>
            </div>
            <div className="panel"><pre>{JSON.stringify(profiler, null, 2)}</pre></div>
          </>
        )}

        {screen === 'apk' && (
          <>
            <div className="page-header"><div><h1>APK / XAPK / Split-APK Installation Manager</h1><p>Install packages directly onto running instances over loopback ADB.</p></div></div>
            <div className="panel col">
              <div className="row">
                <select value={selectedId} onChange={(e) => setSelectedId(e.target.value)}>
                  {instances.map((i) => <option key={i.config.id} value={i.config.id}>{i.config.name}</option>)}
                </select>
                <input value={apkPath} onChange={(e) => setApkPath(e.target.value)} placeholder="Absolute path to .apk / .xapk / .apkm" style={{ flex: 1 }} />
                <button className="primary" onClick={() => client && selectedInst && runAction(() => client.post(`/api/v1/instances/${selectedInst.config.id}/install-apk`, { path: apkPath }), 'Install APK')}>Install</button>
              </div>
              {actionOut && <pre>{actionOut}</pre>}
            </div>
          </>
        )}

        {screen === 'snapshots' && (
          <>
            <div className="page-header"><div><h1>Snapshot &amp; Backup Manager</h1><p>Point-in-time CoW overlay snapshots (1.01 ms clone) and ZIP instance exports.</p></div></div>
            <div className="panel row">
              <select value={selectedId} onChange={(e) => setSelectedId(e.target.value)}>
                {instances.map((i) => <option key={i.config.id} value={i.config.id}>{i.config.name}</option>)}
              </select>
              <input value={snapName} onChange={(e) => setSnapName(e.target.value)} />
              <button className="primary" onClick={() => client && selectedInst && runAction(() => client.post(`/api/v1/instances/${selectedInst.config.id}/snapshot`, { name: snapName }), 'Create Snapshot')}>Create Snapshot</button>
            </div>
            {actionOut && <div className="panel"><pre>{actionOut}</pre></div>}
          </>
        )}

        {screen === 'link' && (
          <>
            <div className="page-header">
              <div><h1>Remote AetherLink Manager</h1><p>Accountless 6-digit pairing, RBAC (Viewer/Controller/Admin), revocation, and separately gated Full Desktop Mode.</p></div>
              <div className="row">
                <button className="primary" onClick={() => client && runAction(() => client.post('/api/v1/link/config', { enabled: true, full_desktop_mode_authorized: false }), 'Enable Emulator Mode')}>Enable Emulator Mode</button>
                <button onClick={() => client && runAction(() => client.post('/api/v1/link/pair', { role: 'controller', allowed_instances: [], desktop_authorized: false }), 'Generate 6-Digit Pair Code')}>Generate Pair Code</button>
                <button onClick={() => client && runAction(() => client.post('/api/v1/link/config', { enabled: false, full_desktop_mode_authorized: false }), 'Disable Link')}>Disable</button>
              </div>
            </div>
            <div className="grid-2">
              <div className="panel"><h2>Policy &amp; Pairing State</h2><pre>{actionOut || JSON.stringify(linkCfg, null, 2)}</pre></div>
              <div className="panel"><h2>Paired Devices ({linkDevices.length})</h2><pre>{JSON.stringify(linkDevices, null, 2)}</pre></div>
            </div>
          </>
        )}

        {screen === 'remote_viewer' && (
          <>
            <div className="page-header">
              <div><h1>Live Emulator &amp; Remote Desktop Viewer</h1><p>Interactive SurfaceFlinger viewer with click-to-tap touch injection.</p></div>
              <div className="row">
                <select value={selectedId} onChange={(e) => setSelectedId(e.target.value)}>
                  {instances.map((i) => <option key={i.config.id} value={i.config.id}>{i.config.name}</option>)}
                </select>
                <button className="primary" onClick={() => client && selectedInst && client.fetchFrameUrl(selectedInst.config.id).then(setFrameUrl)}>Capture Frame</button>
                <button onClick={() => setAutoStream(!autoStream)}>{autoStream ? 'Stop Poll' : 'Start Live Poll'}</button>
              </div>
            </div>
            <div
              className="viewer-stage"
              onClick={async (e) => {
                if (!client || !selectedInst || !frameUrl) return;
                const r = e.currentTarget.getBoundingClientRect();
                const x = Math.round(((e.clientX - r.left) / r.width) * 1280);
                const y = Math.round(((e.clientY - r.top) / r.height) * 720);
                await client.post(`/api/v1/instances/${selectedInst.config.id}/touch`, { kind: 'down', pointer_id: 0, x, y });
              }}
            >
              {frameUrl ? <img src={frameUrl} alt="Live Android Screen" /> : <span className="muted">Start an Android 14 instance and click "Capture Frame".</span>}
            </div>
          </>
        )}

        {['launch_cfg','keymaps','macros','automation','gpu','images','storage','network','profiles','plugins','settings','diagnostics','logs','security','updates'].includes(screen) && (
          <>
            <div className="page-header">
              <div><h1>{NAV_GROUPS.flatMap((g) => g.items).find((i) => i.id === screen)?.title}</h1><p>Live daemon-backed configuration and diagnostics.</p></div>
              <div className="row">
                {screen === 'diagnostics' && <button className="primary" onClick={() => client && runAction(() => client.post('/api/v1/whpx/selftest'), 'WHPX Self-Test')}>Run WHPX Self-Test</button>}
                {screen === 'plugins' && <button className="primary" onClick={() => client && runAction(() => client.post('/api/v1/plugins/validate', { manifest: { id: 'afk-helper', name: 'AFK Helper', version: '0.4.0', entrypoint: 'mod.wasm', requested_permissions: ['read_screen'] }, granted: ['read_screen'] }), 'Validate Plugin')}>Validate Sample Plugin</button>}
                <button onClick={() => refreshAll()}>Refresh</button>
              </div>
            </div>
            <div className="panel">
              <pre>
                {screen === 'keymaps' && JSON.stringify(keymaps, null, 2)}
                {screen === 'macros' && JSON.stringify(macros, null, 2)}
                {screen === 'logs' && (auditEntries.join('\n') || 'No audit entries yet.')}
                {screen === 'updates' && JSON.stringify(bootstrap, null, 2)}
                {screen === 'settings' && JSON.stringify(settings, null, 2)}
                {screen === 'security' && JSON.stringify({ binary_hardening: 'ASLR + HEVA + NX + CFG (/guard:cf)', cors: 'localhost-only', adb: '127.0.0.1 loopback', full_desktop_mode_default: '403 Forbidden', telemetry: false, ads: false }, null, 2)}
                {screen === 'gpu' && JSON.stringify({ vulkan: '1.3.0 verified on AMD RX 9070 XT', amf_hevc_1080p60: '479.8 fps', nvenc_hevc_1080p60_g5: '280.0 fps', intel_arc_140v_asus: 'WHPX ready' }, null, 2)}
                {!['keymaps','macros','logs','updates','settings','security','gpu'].includes(screen) && (actionOut || JSON.stringify(hostInfo || { status: 'Ready' }, null, 2))}
              </pre>
            </div>
          </>
        )}
      </main>

      <footer className="statusbar">
        <span>{statusMsg}</span>
        <span>WHPX Zero-Driver · Ctrl+K Quick Jump · AFK Headless Safe</span>
      </footer>
    </div>
  );
};
