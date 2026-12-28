import React, { useEffect, useMemo, useState } from 'react';
import {
  Activity, Cpu, Gamepad2, HardDrive, Layers, LayoutGrid, Monitor,
  MoreVertical, Package, Play, Plus, RefreshCw, Search, Settings,
  Shield, Smartphone, Square, Sun, Moon, Trash2, Copy, Download,
  Zap, CheckCircle2, Radio, List, Grid, Sparkles,
} from 'lucide-react';
import {
  AetherClient, InstanceView, LocalApkEntry, nativeListLocalApks,
} from './api';
import { CreateDeviceModal, CreateDevicePayload } from './components/CreateDeviceModal';
import { DeviceSettingsModal } from './components/DeviceSettingsModal';
import { GlobalSettingsModal } from './components/GlobalSettingsModal';
import { LiveViewportView } from './views/LiveViewportView';

type HubId = 'devices' | 'viewport' | 'library' | 'multi' | 'automation' | 'performance' | 'remote';

const CURATED_GAMES = [
  { name: 'Shattered Pixel Dungeon', pkg: 'com.shatteredpixel.shatteredpixeldungeon', genre: 'OpenGL Roguelike', color: '#1e3a5f', p50: '21 ms', apkHint: 'ShatteredPixelDungeon' },
  { name: 'Unciv', pkg: 'com.unciv.app', genre: '4X Strategy (libGDX)', color: '#1b4332', p50: '44 ms', apkHint: 'Unciv' },
  { name: 'Pixel Wheels', pkg: 'com.agateau.tinywheels.android', genre: '2D/GL Racing', color: '#5c2b29', p50: 'Verified', apkHint: 'PixelWheels' },
  { name: '2048 Open Source', pkg: 'com.uberspot.a2048', genre: 'Casual Puzzle', color: '#4a3f1f', p50: '17 ms', apkHint: '2048' },
  { name: 'AetherLink Companion', pkg: 'dev.aetherdroid.link', genre: 'Remote Companion', color: '#0c4a6e', p50: '17 ms', apkHint: 'AetherLink' },
  { name: 'VLC for Android', pkg: 'org.videolan.vlc', genre: 'Media & Streaming', color: '#5c3317', p50: '20 ms', apkHint: 'VLC' },
  { name: 'Termux', pkg: 'com.termux', genre: 'Linux Terminal', color: '#1f2937', p50: '21 ms', apkHint: 'Termux' },
  { name: 'AnkiDroid', pkg: 'com.ichi2.anki', genre: 'Productivity', color: '#1e3a8a', p50: '18 ms', apkHint: 'AnkiDroid' },
];

export const App: React.FC = () => {
  const [hub, setHub] = useState<HubId>('devices');
  const [client, setClient] = useState<AetherClient | null>(null);
  const [daemonOk, setDaemonOk] = useState(false);
  const [host, setHost] = useState<any>(null);
  const [profiler, setProfiler] = useState<any>(null);
  const [instances, setInstances] = useState<InstanceView[]>([]);
  const [selectedId, setSelectedId] = useState('');
  const [auditLogs, setAuditLogs] = useState<string[]>([]);
  const [bootstrap, setBootstrap] = useState<any>(null);
  const [linkCfg, setLinkCfg] = useState<any>(null);
  const [linkDevices, setLinkDevices] = useState<any[]>([]);
  const [pairingCode, setPairingCode] = useState<string | null>(null);
  const [desktopFrame, setDesktopFrame] = useState<string | null>(null);
  const [localApks, setLocalApks] = useState<LocalApkEntry[]>([]);
  const [installedPkgs, setInstalledPkgs] = useState<string[]>([]);
  const [vulkanProof, setVulkanProof] = useState<any>(null);

  // UI state
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [accent, setAccent] = useState('#0ea5e9');
  const [density, setDensity] = useState<'comfortable' | 'compact' | 'advanced'>('comfortable');
  const [viewMode, setViewMode] = useState<'grid' | 'list'>('grid');
  const [filterState, setFilterState] = useState<'all' | 'online' | 'offline'>('all');
  const [search, setSearch] = useState('');
  const [openMenuId, setOpenMenuId] = useState<string | null>(null);
  const [showCreate, setShowCreate] = useState(false);
  const [settingsInst, setSettingsInst] = useState<InstanceView | null>(null);
  const [showGlobalSettings, setShowGlobalSettings] = useState(false);
  const [minimizeToTray, setMinimizeToTray] = useState(true);
  const [staggerSecs, setStaggerSecs] = useState(5);
  const [arrangement, setArrangement] = useState<'grid' | 'diagonal'>('grid');
  const [toast, setToast] = useState<string | null>(null);
  const [ramHistory, setRamHistory] = useState<number[]>([]);
  const [macroName, setMacroName] = useState('AFK Auto-Collect Loop');
  const [macroSteps, setMacroSteps] = useState([
    { action: 'Tap', detail: '960, 540', delayMs: 600 },
    { action: 'Wait', detail: '5000 ms', delayMs: 5000 },
    { action: 'Tap', detail: '1620, 920', delayMs: 400 },
  ]);

  const notify = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3600);
  };

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    document.documentElement.style.setProperty('--accent', accent);
    document.body.setAttribute('data-density', density);
  }, [theme, accent, density]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        document.getElementById('global-search-input')?.focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const refreshAll = async (c: AetherClient) => {
    try {
      const [h, inst, prof, lk, devs, aud, boot] = await Promise.all([
        c.get<any>('/api/v1/host'),
        c.get<InstanceView[]>('/api/v1/instances'),
        c.get<any>('/api/v1/profiler'),
        c.get<any>('/api/v1/link/config'),
        c.get<any[]>('/api/v1/link/devices'),
        c.get<any>('/api/v1/audit'),
        c.get<any>('/api/v1/bootstrap/status'),
      ]);
      setDaemonOk(true);
      setHost(h);
      setInstances(inst);
      setProfiler(prof);
      setLinkCfg(lk);
      setLinkDevices(devs);
      setAuditLogs(aud.lines || []);
      setBootstrap(boot);
      if (prof?.vm_total_rss_mb !== undefined) {
        setRamHistory((prev) => [...prev.slice(-23), Math.round(prof.vm_total_rss_mb)]);
      }
      if (!selectedId && inst.length > 0) setSelectedId(inst[0].config.id);
    } catch {
      setDaemonOk(false);
    }
  };

  useEffect(() => {
    AetherClient.autoConnect().then((c) => {
      setClient(c);
      refreshAll(c);
      nativeListLocalApks().then(setLocalApks);
    });
  }, []);

  useEffect(() => {
    if (!client) return;
    const t = setInterval(() => refreshAll(client), 3000);
    return () => clearInterval(t);
  }, [client, selectedId]);

  const activeInst = useMemo(
    () => instances.find((i) => i.config.id === selectedId) || instances[0] || null,
    [instances, selectedId],
  );

  const runningInstances = useMemo(
    () => instances.filter((i) => i.metrics.state === 'running' || i.metrics.state === 'afk_headless'),
    [instances],
  );

  const filteredInstances = useMemo(() => {
    return instances.filter((i) => {
      const online = i.metrics.state === 'running' || i.metrics.state === 'afk_headless';
      if (filterState === 'online' && !online) return false;
      if (filterState === 'offline' && online) return false;
      if (search.trim() && !i.config.name.toLowerCase().includes(search.toLowerCase())) return false;
      return true;
    });
  }, [instances, filterState, search]);

  const handleCreateDevices = async (p: CreateDevicePayload) => {
    if (!client) return;
    const [w, h] = p.orientation === 'portrait' ? [1080, 1920] : [1920, 1080];
    for (let idx = 0; idx < p.count; idx++) {
      const nm = p.count > 1 ? `${p.name}-${idx + 1}` : p.name;
      await client.post('/api/v1/instances', {
        name: nm,
        image_id: p.image_id,
        vcpus: p.vcpus,
        ram_mb: p.ram_mb,
        disk_size_gb: p.small_disk_mode ? 3 : 16,
        width: w,
        height: h,
        dpi: p.orientation === 'portrait' ? 420 : 280,
        mode: p.mode,
        backend: p.backend,
        headless: p.headless,
      });
    }
    await refreshAll(client);
    notify(p.count > 1 ? `Created ${p.count} Android instances` : `Created "${p.name}"`);
  };

  const handleStartStop = async (inst: InstanceView) => {
    if (!client) return;
    const online = inst.metrics.state === 'running' || inst.metrics.state === 'afk_headless';
    try {
      notify(online ? `Stopping ${inst.config.name}…` : `Launching ${inst.config.name}…`);
      await client.post(`/api/v1/instances/${inst.config.id}/${online ? 'stop' : 'start'}`);
      await refreshAll(client);
      notify(online ? `Stopped ${inst.config.name}` : `Launched ${inst.config.name}`);
    } catch (e) {
      notify(`Action failed: ${String(e)}`);
    }
  };

  const handleSaveInstanceConfig = async (id: string, patch: Record<string, unknown>, mode?: string) => {
    if (!client) return;
    await client.post(`/api/v1/instances/${id}/config`, patch);
    if (mode) await client.post(`/api/v1/instances/${id}/mode`, { mode });
    await refreshAll(client);
    notify('Device settings saved');
  };

  const handleInstallApk = async (apkPath: string, label: string) => {
    if (!client || !activeInst) { notify('Start an Android instance first'); return; }
    try {
      notify(`Installing ${label} onto ${activeInst.config.name}…`);
      await client.post(`/api/v1/instances/${activeInst.config.id}/install-apk`, { path: apkPath });
      notify(`Installed ${label}`);
      refreshInstalledApps(activeInst.config.id);
    } catch (e) {
      notify(`APK install failed: ${String(e)}`);
    }
  };

  const refreshInstalledApps = async (id: string) => {
    if (!client) return;
    try {
      const res = await client.get<{ packages: string[] }>(`/api/v1/instances/${id}/apps`);
      setInstalledPkgs(res.packages || []);
    } catch {
      setInstalledPkgs([]);
    }
  };

  const handleLaunchApp = async (pkg: string, name: string) => {
    if (!client || !activeInst) { notify('Start an Android instance first'); return; }
    try {
      await client.post(`/api/v1/instances/${activeInst.config.id}/apps/launch`, { package: pkg });
      notify(`Launched ${name} on ${activeInst.config.name}`);
      setHub('viewport');
    } catch (e) {
      notify(`Launch failed (is ${name} installed?): ${String(e)}`);
    }
  };

  const totalVmRam = profiler?.vm_total_rss_mb ? Math.round(profiler.vm_total_rss_mb) : 0;
  const daemonRss = host?.daemon_rss_mb ? Math.round(host.daemon_rss_mb) : 0;

  return (
    <div className="app-shell" onClick={() => setOpenMenuId(null)}>
      {/* Top Command Bar */}
      <header className="topbar">
        <div className="brand-group">
          <div className="brand-logo">AD</div>
          <div>
            <div className="row" style={{ gap: 6 }}>
              <span className="brand-title">AetherDroid</span>
              <span className="version-badge">v0.4.0</span>
            </div>
            <div className="brand-sub">Mission Control · WHPX Zero-Driver</div>
          </div>
          <span className={`pill ${daemonOk ? 'ok' : 'err'}`} style={{ marginLeft: 8 }}>
            <span className={`dot ${daemonOk ? 'ok' : 'err'}`} />
            {daemonOk ? 'DAEMON ONLINE' : 'RECONNECTING'}
          </span>
          {host?.backends?.whpx_available && <span className="pill accent">WHPX + VULKAN</span>}
        </div>

        <div className="row">
          <div className="row" style={{ position: 'relative' }}>
            <Search size={13} style={{ position: 'absolute', left: 9, color: 'var(--muted)' }} />
            <input
              id="global-search-input"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search devices or apps (Ctrl+K)…"
              style={{ paddingLeft: 28, width: 230 }}
            />
          </div>
          <button className="primary" onClick={() => setShowCreate(true)}>
            <Plus size={14} /> New Device
          </button>
          <button
            className="danger"
            disabled={runningInstances.length === 0}
            onClick={async () => {
              if (!client) return;
              await client.post('/api/v1/instances/batch/stop', { ids: runningInstances.map((i) => i.config.id) });
              await refreshAll(client);
              notify('Stopped all running instances');
            }}
          >
            <Square size={12} /> Shutdown All
          </button>
          <button className="icon-btn" onClick={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))} title="Toggle Theme">
            {theme === 'dark' ? <Sun size={15} /> : <Moon size={15} />}
          </button>
          <button className="icon-btn" onClick={() => setShowGlobalSettings(true)} title="Preferences & System">
            <Settings size={15} />
          </button>
        </div>
      </header>

      {/* Slim Left Icon Rail */}
      <aside className="rail">
        <div className="rail-group">
          {([
            ['devices', 'Devices', <Layers size={18} />],
            ['viewport', 'Viewport', <Monitor size={18} />],
            ['library', 'Library', <Gamepad2 size={18} />],
            ['multi', 'Multi-Wall', <LayoutGrid size={18} />],
            ['automation', 'Macros', <Zap size={18} />],
            ['performance', 'Monitor', <Activity size={18} />],
            ['remote', 'AetherLink', <Radio size={18} />],
          ] as [HubId, string, React.ReactNode][]).map(([id, label, icon]) => (
            <button key={id} className={`rail-btn ${hub === id ? 'active' : ''}`} onClick={() => setHub(id)}>
              {icon}
              <span>{label}</span>
            </button>
          ))}
        </div>

        <div className="rail-group">
          <button className="rail-btn" onClick={() => setShowGlobalSettings(true)}>
            <Settings size={18} />
            <span>Settings</span>
          </button>
        </div>
      </aside>

      {/* Main Workspace */}
      <main className="workspace">
        {/* HUB 1: DEVICES MISSION CONTROL (WSLUI + MuMuPlayer + LDPlayer) */}
        {hub === 'devices' && (
          <>
            <div className="filter-strip" style={{ justifyContent: 'space-between' }}>
              <div className="row">
                <button className={filterState === 'all' ? 'primary' : ''} onClick={() => setFilterState('all')}>
                  All ({instances.length})
                </button>
                <button className={filterState === 'online' ? 'success' : ''} onClick={() => setFilterState('online')}>
                  <span className="dot ok" /> Online ({runningInstances.length})
                </button>
                <button className={filterState === 'offline' ? 'primary' : ''} onClick={() => setFilterState('offline')}>
                  Offline ({instances.length - runningInstances.length})
                </button>
              </div>
              <div className="row">
                <span className="pill">HOST {host?.host?.cpu_brand?.split(' ').slice(0, 4).join(' ') || 'Detecting…'}</span>
                <button className="icon-btn" onClick={() => client && refreshAll(client)} title="Refresh"><RefreshCw size={14} /></button>
                <button className={`icon-btn ${viewMode === 'grid' ? 'primary' : ''}`} onClick={() => setViewMode('grid')} title="Card Grid"><Grid size={14} /></button>
                <button className={`icon-btn ${viewMode === 'list' ? 'primary' : ''}`} onClick={() => setViewMode('list')} title="Compact List"><List size={14} /></button>
              </div>
            </div>

            {filteredInstances.length === 0 ? (
              <div className="panel col" style={{ alignItems: 'center', padding: 48, textAlign: 'center', gap: 12 }}>
                <Sparkles size={32} color="var(--accent)" />
                <div style={{ fontSize: 16, fontWeight: 700 }}>Ready to Launch Your First Android 14 Instance</div>
                <div className="muted" style={{ maxWidth: 460 }}>
                  AetherDroid uses shared read-only Android images with per-instance Copy-on-Write overlays and signed Microsoft WHPX virtualization — zero kernel drivers, zero ads.
                </div>
                <button className="primary" onClick={() => setShowCreate(true)}><Plus size={14} /> Create Android Device</button>
              </div>
            ) : viewMode === 'grid' ? (
              <div className="instance-grid">
                {filteredInstances.map((inst) => {
                  const online = inst.metrics.state === 'running' || inst.metrics.state === 'afk_headless';
                  return (
                    <div key={inst.config.id} className={`inst-card ${online ? 'online' : ''}`}>
                      <div className="inst-card-head">
                        <div className="row" style={{ gap: 6 }}>
                          <span className="pill accent">Android {inst.config.device.android_version}</span>
                          <span className="pill">{inst.config.mode}</span>
                        </div>
                        <div className="row" style={{ gap: 6 }}>
                          <span className={`pill ${online ? 'ok' : ''}`}>{online ? 'ONLINE' : 'OFFLINE'}</span>
                          <button
                            className="ghost icon-btn"
                            onClick={(e) => {
                              e.stopPropagation();
                              setOpenMenuId((cur) => (cur === inst.config.id ? null : inst.config.id));
                            }}
                          >
                            <MoreVertical size={15} />
                          </button>
                        </div>
                      </div>

                      {openMenuId === inst.config.id && (
                        <div className="ctx-menu" onClick={(e) => e.stopPropagation()}>
                          <button onClick={() => { setSettingsInst(inst); setOpenMenuId(null); }}><Settings size={13} /> Device Settings</button>
                          <button onClick={async () => {
                            if (!client) return;
                            await client.post(`/api/v1/instances/${inst.config.id}/trim`);
                            notify(`Trimmed idle memory on ${inst.config.name}`);
                            setOpenMenuId(null);
                          }}><Cpu size={13} /> Smart Memory Trim</button>
                          <button onClick={async () => {
                            if (!client) return;
                            await client.post(`/api/v1/instances/${inst.config.id}/clone`, { name: `${inst.config.name}-Copy` });
                            await refreshAll(client);
                            notify(`Cloned ${inst.config.name}`);
                            setOpenMenuId(null);
                          }}><Copy size={13} /> Clone Device</button>
                          <button onClick={async () => {
                            if (!client) return;
                            await client.post(`/api/v1/instances/${inst.config.id}/snapshot`, { name: `snap-${Date.now()}` });
                            notify(`Snapshot created for ${inst.config.name}`);
                            setOpenMenuId(null);
                          }}><Download size={13} /> Create Snapshot</button>
                          <button className="danger" onClick={async () => {
                            if (!client) return;
                            await client.del(`/api/v1/instances/${inst.config.id}`);
                            await refreshAll(client);
                            notify(`Deleted ${inst.config.name}`);
                            setOpenMenuId(null);
                          }}><Trash2 size={13} /> Delete Device</button>
                        </div>
                      )}

                      <div>
                        <div className="inst-name">
                          <span className={`dot ${online ? 'ok' : ''}`} />
                          {inst.config.name}
                        </div>
                        <div className="inst-sub">
                          {inst.config.vcpus} Cores · {(inst.config.ram_mb / 1024).toFixed(0)} GB RAM · {inst.config.display.width}×{inst.config.display.height} · ADB :{inst.config.network.adb_host_port}
                        </div>
                      </div>

                      <div className="inst-telemetry">
                        <div>
                          <div className="tel-label">OVERLAY</div>
                          <div className="tel-val">{inst.metrics.disk_overlay_mb.toFixed(0)} MB</div>
                        </div>
                        <div>
                          <div className="tel-label">MEMORY</div>
                          <div className="tel-val">{online ? `${inst.metrics.ram_rss_mb.toFixed(0)} MB` : '—'}</div>
                        </div>
                        <div>
                          <div className="tel-label">CPU</div>
                          <div className="tel-val">{online ? `${inst.metrics.cpu_percent.toFixed(1)}%` : '—'}</div>
                        </div>
                      </div>

                      <div className="inst-actions">
                        <button
                          className={`main-act ${online ? 'warn' : 'success'}`}
                          onClick={() => handleStartStop(inst)}
                        >
                          {online ? <Square size={13} /> : <Play size={13} />}
                          {online ? 'Stop' : 'Launch'}
                        </button>
                        <button
                          disabled={!online}
                          onClick={() => { setSelectedId(inst.config.id); setHub('viewport'); }}
                          title="Open Live Viewport"
                        >
                          <Monitor size={14} /> View
                        </button>
                        <button onClick={() => setSettingsInst(inst)} title="Device Settings">
                          <Settings size={14} />
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            ) : (
              <div className="panel" style={{ padding: 0, overflow: 'hidden' }}>
                <table>
                  <thead>
                    <tr>
                      <th>Device</th><th>Specs</th><th>Display</th><th>RAM RSS</th><th>Overlay</th><th>Status</th><th>Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredInstances.map((inst) => {
                      const online = inst.metrics.state === 'running' || inst.metrics.state === 'afk_headless';
                      return (
                        <tr key={inst.config.id}>
                          <td><strong>{inst.config.name}</strong></td>
                          <td>{inst.config.vcpus}C / {(inst.config.ram_mb / 1024).toFixed(0)}G</td>
                          <td>{inst.config.display.width}×{inst.config.display.height}</td>
                          <td>{online ? `${inst.metrics.ram_rss_mb.toFixed(0)} MB` : '—'}</td>
                          <td>{inst.metrics.disk_overlay_mb.toFixed(0)} MB</td>
                          <td><span className={`pill ${online ? 'ok' : ''}`}>{online ? 'ONLINE' : 'OFFLINE'}</span></td>
                          <td>
                            <div className="row">
                              <button className={online ? 'warn' : 'success'} onClick={() => handleStartStop(inst)}>
                                {online ? 'Stop' : 'Launch'}
                              </button>
                              <button onClick={() => setSettingsInst(inst)}><Settings size={13} /></button>
                            </div>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </>
        )}

        {/* HUB 2: LIVE VIEWPORT & GAMING */}
        {hub === 'viewport' && (
          <LiveViewportView
            client={client}
            instances={instances}
            selectedId={selectedId}
            onSelectId={setSelectedId}
            onOpenSettings={setSettingsInst}
            onToast={notify}
          />
        )}

        {/* HUB 3: GAME & APP LIBRARY (Conscherry-inspired) */}
        {hub === 'library' && (
          <>
            <div className="filter-strip" style={{ justifyContent: 'space-between' }}>
              <div className="row">
                <Gamepad2 size={15} color="var(--accent)" />
                <strong>Game &amp; Application Library</strong>
                <span className="pill accent">{localApks.length} Local APKs Ready</span>
              </div>
              <div className="row">
                <span className="muted">Target Instance:</span>
                <select value={activeInst?.config.id || ''} onChange={(e) => { setSelectedId(e.target.value); refreshInstalledApps(e.target.value); }}>
                  {instances.map((i) => <option key={i.config.id} value={i.config.id}>{i.config.name} ({i.metrics.state})</option>)}
                </select>
                <button onClick={() => activeInst && refreshInstalledApps(activeInst.config.id)}>
                  <RefreshCw size={13} /> Scan Installed
                </button>
              </div>
            </div>

            <div className="game-grid">
              {CURATED_GAMES.filter((g) => !search || g.name.toLowerCase().includes(search.toLowerCase())).map((g) => {
                const localApk = localApks.find((a) => a.name.toLowerCase().includes(g.apkHint.toLowerCase()));
                const isInstalled = installedPkgs.includes(g.pkg);
                return (
                  <div key={g.pkg} className="game-card">
                    <div className="game-poster" style={{ background: `linear-gradient(135deg, ${g.color}, #11151d)` }}>
                      <div className="row" style={{ justifyContent: 'space-between' }}>
                        <span className="pill" style={{ background: 'rgba(0,0,0,0.45)' }}>{g.p50}</span>
                        {isInstalled && <span className="pill ok">Installed</span>}
                      </div>
                      <div style={{ fontWeight: 800, fontSize: 15, color: '#fff' }}>{g.name}</div>
                    </div>
                    <div className="game-body">
                      <div className="game-meta">{g.genre}</div>
                      <div className="game-meta" style={{ opacity: 0.7 }}>{g.pkg}</div>
                      <div className="row" style={{ marginTop: 'auto', paddingTop: 6 }}>
                        <button className="primary" style={{ flex: 1 }} onClick={() => handleLaunchApp(g.pkg, g.name)}>
                          <Play size={13} /> Launch
                        </button>
                        {localApk && (
                          <button onClick={() => handleInstallApk(localApk.path, g.name)} title={`Install ${localApk.name}`}>
                            <Package size={13} /> Install
                          </button>
                        )}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>

            {localApks.length > 0 && (
              <div className="panel">
                <div className="panel-title">Local Verified APK Repository ({localApks.length} Packages)</div>
                <table>
                  <thead><tr><th>Package File</th><th>Size</th><th>Action</th></tr></thead>
                  <tbody>
                    {localApks.slice(0, 12).map((a) => (
                      <tr key={a.path}>
                        <td><code>{a.name}</code></td>
                        <td>{a.size_mb.toFixed(2)} MB</td>
                        <td><button onClick={() => handleInstallApk(a.path, a.name)}>Install to Active Instance</button></td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </>
        )}

        {/* HUB 4: MULTI-INSTANCE WALL */}
        {hub === 'multi' && (
          <>
            <div className="filter-strip" style={{ justifyContent: 'space-between' }}>
              <div className="row">
                <LayoutGrid size={15} color="var(--accent)" />
                <strong>Multi-Instance Orchestrator &amp; Synchronizer</strong>
                <span className="pill ok">{runningInstances.length} Active</span>
              </div>
              <div className="row">
                <button className="primary" onClick={async () => {
                  if (!client) return;
                  const res = await client.post<any>('/api/v1/instances/sync/key', { keycode: 3 });
                  notify(`Synced HOME key to ${res.synced}/${res.total} instances`);
                }}>Sync HOME to All</button>
                <button onClick={async () => {
                  if (!client) return;
                  const res = await client.post<any>('/api/v1/instances/sync/touch', { pointer_id: 0, x: 540, y: 960, action: 'tap' });
                  notify(`Synced Center Tap to ${res.synced}/${res.total} instances`);
                }}>Sync Tap to All</button>
              </div>
            </div>

            <div className="instance-grid">
              {instances.map((i) => {
                const online = i.metrics.state === 'running' || i.metrics.state === 'afk_headless';
                return (
                  <div key={i.config.id} className={`inst-card ${online ? 'online' : ''}`}>
                    <div className="inst-card-head">
                      <strong>{i.config.name}</strong>
                      <span className={`pill ${online ? 'ok' : ''}`}>{i.metrics.state}</span>
                    </div>
                    <div className="muted">
                      Mode: <strong>{i.config.mode}</strong> · {i.config.vcpus}C / {(i.config.ram_mb / 1024).toFixed(0)}G · RSS {i.metrics.ram_rss_mb.toFixed(0)} MB
                    </div>
                    <div className="row">
                      {(['performance', 'balanced', 'eco', 'afk'] as const).map((m) => (
                        <button
                          key={m}
                          className={i.config.mode === m ? 'primary' : ''}
                          style={{ padding: '4px 8px', fontSize: 11.5 }}
                          onClick={async () => {
                            if (!client) return;
                            await client.post(`/api/v1/instances/${i.config.id}/mode`, { mode: m });
                            await refreshAll(client);
                            notify(`${i.config.name} switched to ${m}`);
                          }}
                        >{m}</button>
                      ))}
                    </div>
                  </div>
                );
              })}
            </div>
          </>
        )}

        {/* HUB 5: AUTOMATION & MACROS */}
        {hub === 'automation' && (
          <div className="grid-2">
            <div className="panel col">
              <div className="panel-title">Visual Macro &amp; AFK Script Editor</div>
              <input value={macroName} onChange={(e) => setMacroName(e.target.value)} />
              <table>
                <thead><tr><th>#</th><th>Step</th><th>Parameters</th><th>Delay</th></tr></thead>
                <tbody>
                  {macroSteps.map((s, idx) => (
                    <tr key={idx}>
                      <td>{idx + 1}</td>
                      <td><span className="pill accent">{s.action}</span></td>
                      <td><code>{s.detail}</code></td>
                      <td>{s.delayMs} ms</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              <div className="row">
                <button onClick={() => setMacroSteps((prev) => [...prev, { action: 'Tap', detail: '640, 360', delayMs: 500 }])}>
                  <Plus size={13} /> Add Tap
                </button>
                <button onClick={() => setMacroSteps((prev) => [...prev, { action: 'Wait', detail: '2000 ms', delayMs: 2000 }])}>
                  <Plus size={13} /> Add Wait
                </button>
                <button className="primary" onClick={async () => {
                  if (!client) return;
                  await client.post('/api/v1/macros', {
                    id: crypto.randomUUID(),
                    name: macroName,
                    loop_count: 0,
                    steps: macroSteps.map((s) => ({ SleepMs: s.delayMs })),
                  });
                  notify(`Saved macro "${macroName}"`);
                }}>Save Macro</button>
              </div>
            </div>

            <div className="panel col">
              <div className="panel-title">AFK Watchdog &amp; Permitted Automation Policy</div>
              <div className="setting-row">
                <div><div className="setting-row-title">Automatic Crash Recovery</div><div className="setting-row-desc">Exponential backoff restart (5s → 30s) when an AFK instance exits unexpectedly</div></div>
                <span className="pill ok">Active</span>
              </div>
              <div className="setting-row">
                <div><div className="setting-row-title">Plugin Sandbox Isolation</div><div className="setting-row-desc">Untrusted plugins require explicit permission grants (no ambient filesystem/network access)</div></div>
                <span className="pill ok">Enforced</span>
              </div>
            </div>
          </div>
        )}

        {/* HUB 6: PERFORMANCE & STORAGE */}
        {hub === 'performance' && (
          <>
            <div className="kpi-grid">
              <div className="kpi-card">
                <div className="tel-label">DAEMON RSS</div>
                <div className="kpi-val">{daemonRss} MB</div>
                <div className="muted">Zero-bloat Rust host service</div>
              </div>
              <div className="kpi-card">
                <div className="tel-label">ANDROID VM RSS</div>
                <div className="kpi-val">{totalVmRam} MB</div>
                <div className="muted">{runningInstances.length} active instance(s)</div>
              </div>
              <div className="kpi-card">
                <div className="tel-label">HOST RAM AVAILABLE</div>
                <div className="kpi-val">{host ? `${(host.host.available_ram_mb / 1024).toFixed(1)} GB` : '—'}</div>
                <div className="muted">of {host ? `${(host.host.total_ram_mb / 1024).toFixed(1)} GB` : '—'}</div>
              </div>
              <div className="kpi-card">
                <div className="tel-label">2 GB MULTI-INSTANCE CAPACITY</div>
                <div className="kpi-val">{host?.capacity_estimate?.multi_instance_2gb ?? '—'}×</div>
                <div className="muted">Recommended safe ceiling</div>
              </div>
            </div>

            <div className="grid-2">
              <div className="panel col">
                <div className="panel-title">Live VM Memory Telemetry (MB)</div>
                <svg viewBox="0 0 360 90" style={{ width: '100%', height: 96, background: 'var(--surface-2)', borderRadius: 6 }}>
                  {ramHistory.length > 1 && (
                    <polyline
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="2.5"
                      points={ramHistory.map((v, idx) => {
                        const x = (idx / Math.max(1, ramHistory.length - 1)) * 340 + 10;
                        const maxV = Math.max(1024, ...ramHistory);
                        const y = 80 - (v / maxV) * 68;
                        return `${x},${y}`;
                      }).join(' ')}
                    />
                  )}
                </svg>
                <div className="muted">Shared read-only Android 14 base image + per-instance sparse CoW overlays.</div>
              </div>

              <div className="panel col">
                <div className="panel-title">Physical GPU &amp; Vulkan Hardware Verification</div>
                <div className="row">
                  <button className="primary" disabled={!activeInst} onClick={async () => {
                    if (!client || !activeInst) return;
                    try {
                      const v = await client.get(`/api/v1/instances/${activeInst.config.id}/vulkan`);
                      setVulkanProof(v);
                      notify('Verified live guest Vulkan device');
                    } catch (e) {
                      notify(`Vulkan check requires running instance: ${String(e)}`);
                    }
                  }}>Inspect Live Guest Vulkan (`vkjson`)</button>
                </div>
                <pre>{vulkanProof ? JSON.stringify(vulkanProof, null, 2) : 'Click above while an Android 14 instance is running to verify physical GPU pass-through.'}</pre>
              </div>
            </div>
          </>
        )}

        {/* HUB 7: AETHERLINK REMOTE PLAY & REMOTE DESKTOP */}
        {hub === 'remote' && (
          <div className="grid-2">
            <div className="panel col" style={{ gap: 12 }}>
              <div className="panel-title">
                <span>AetherLink Mobile Remote Control</span>
                <span className={`pill ${linkCfg?.enabled ? 'ok' : ''}`}>{linkCfg?.enabled ? 'ENABLED' : 'DISABLED'}</span>
              </div>

              <div className="setting-row" style={{ marginBottom: 0 }}>
                <div>
                  <div className="setting-row-title">Allow Remote Control (Emulator Mode)</div>
                  <div className="setting-row-desc">Stream Android instances to AetherLink on your Samsung Galaxy S22 Ultra over LAN or Tailscale</div>
                </div>
                <input
                  type="checkbox"
                  checked={Boolean(linkCfg?.enabled)}
                  onChange={async (e) => {
                    if (!client) return;
                    await client.post('/api/v1/link/config', {
                      enabled: e.target.checked,
                      full_desktop_mode_authorized: Boolean(linkCfg?.full_desktop_mode_authorized),
                    });
                    await refreshAll(client);
                    notify(e.target.checked ? 'AetherLink enabled' : 'AetherLink disabled');
                  }}
                />
              </div>

              <div className="setting-row" style={{ marginBottom: 0 }}>
                <div>
                  <div className="setting-row-title">Full Windows Desktop Mode (Separate Gate)</div>
                  <div className="setting-row-desc">Disabled by default. Explicitly authorize full host screen viewing when needed.</div>
                </div>
                <input
                  type="checkbox"
                  checked={Boolean(linkCfg?.full_desktop_mode_authorized)}
                  onChange={async (e) => {
                    if (!client) return;
                    await client.post('/api/v1/link/config', {
                      enabled: true,
                      full_desktop_mode_authorized: e.target.checked,
                    });
                    await refreshAll(client);
                    notify(e.target.checked ? 'Full Desktop Mode authorized' : 'Full Desktop Mode revoked');
                  }}
                />
              </div>

              <div className="row">
                <button className="primary" onClick={async () => {
                  if (!client) return;
                  try {
                    await client.post('/api/v1/link/config', {
                      enabled: true,
                      full_desktop_mode_authorized: Boolean(linkCfg?.full_desktop_mode_authorized),
                    });
                    const allowedIds = instances.map((i) => i.config.id);
                    const res = await client.post<any>('/api/v1/link/pair', {
                      role: 'controller',
                      allowed_instances: allowedIds,
                      desktop_authorized: Boolean(linkCfg?.full_desktop_mode_authorized),
                    });
                    setPairingCode(res.code);
                    await refreshAll(client);
                    notify(`Pairing code generated: ${res.code}`);
                  } catch (e) {
                    notify(`Pairing error: ${String(e)}`);
                  }
                }}>
                  <Smartphone size={14} /> Generate 6-Digit Pairing Code
                </button>
                <button onClick={async () => {
                  if (!client) return;
                  try {
                    const url = await client.fetchImageUrl('/api/v1/link/desktop/screen.png');
                    setDesktopFrame(url);
                    notify('Captured authorized Windows Desktop frame');
                  } catch (e) {
                    notify(`Desktop capture blocked: ${String(e)}`);
                  }
                }}>
                  <Monitor size={14} /> Preview Desktop Stream
                </button>
              </div>

              {pairingCode && (
                <div className="panel" style={{ background: 'var(--accent-soft)', borderColor: 'var(--accent)', textAlign: 'center' }}>
                  <div className="muted">Enter this code in AetherLink Android (valid 5 minutes)</div>
                  <div style={{ fontFamily: 'var(--font-mono)', fontSize: 32, fontWeight: 800, letterSpacing: '0.2em', color: 'var(--accent)' }}>
                    {pairingCode}
                  </div>
                  {linkCfg?.tls_fingerprint_sha256 && (
                    <div className="muted" style={{ marginTop: 8, fontSize: 11, wordBreak: 'break-all' }}>
                      LAN HTTPS{linkCfg?.tls_port ? ` (port ${linkCfg.tls_port})` : ''} TLS SHA-256 Pin:{' '}
                      <code style={{ fontFamily: 'var(--font-mono)' }}>{linkCfg.tls_fingerprint_sha256}</code>
                    </div>
                  )}
                </div>
              )}

              <div className="panel-title" style={{ marginTop: 4 }}>Paired Devices ({linkDevices.length})</div>
              <table>
                <thead><tr><th>Device</th><th>Platform</th><th>Role</th><th>Status</th><th>Action</th></tr></thead>
                <tbody>
                  {linkDevices.map((d) => (
                    <tr key={d.device_id}>
                      <td>{d.device_name}</td>
                      <td>{d.platform}</td>
                      <td><span className="pill">{d.role}</span></td>
                      <td><span className={`pill ${d.revoked ? 'err' : 'ok'}`}>{d.revoked ? 'Revoked' : 'Active'}</span></td>
                      <td>
                        {!d.revoked && (
                          <button className="danger" onClick={async () => {
                            if (!client) return;
                            await client.post(`/api/v1/link/devices/${d.device_id}/revoke`);
                            await refreshAll(client);
                            notify(`Revoked ${d.device_name}`);
                          }}>Revoke</button>
                        )}
                      </td>
                    </tr>
                  ))}
                  {linkDevices.length === 0 && (
                    <tr><td colSpan={5} className="muted">No remote devices paired yet.</td></tr>
                  )}
                </tbody>
              </table>
            </div>

            <div className="panel col">
              <div className="panel-title">Remote Desktop Preview &amp; Hardware Encode Fleet</div>
              {desktopFrame ? (
                <img src={desktopFrame} alt="Authorized Desktop Preview" style={{ width: '100%', borderRadius: 6, border: '1px solid var(--border)' }} />
              ) : (
                <div className="muted" style={{ padding: 20, textAlign: 'center', background: 'var(--surface-2)', borderRadius: 6 }}>
                  Full Desktop Mode is disabled by default. Authorize it on the left to preview or stream the Windows desktop.
                </div>
              )}
              <div className="panel-title" style={{ marginTop: 10 }}>Validated Multi-Vendor Hardware Encoders</div>
              <table>
                <thead><tr><th>Host</th><th>GPU</th><th>1080p60 Encode</th><th>WHPX</th></tr></thead>
                <tbody>
                  <tr><td>Primary Workstation</td><td>AMD RX 9070 XT</td><td><code>AMF 358 / 480 fps</code></td><td><code>0.68 ms</code></td></tr>
                  <tr><td>Gigabyte G5 KD</td><td>NVIDIA RTX 3060</td><td><code>NVENC 88 / 280 fps</code></td><td><code>0.81 ms</code></td></tr>
                  <tr><td>ASUS TP3407S</td><td>Intel Arc 140V</td><td><code>QSV 233 / 269 fps</code></td><td><code>1.09 ms</code></td></tr>
                </tbody>
              </table>
            </div>
          </div>
        )}
      </main>

      {/* WSLUI-Inspired Bottom Mission Control Status Bar */}
      <footer className="statusbar">
        <div>
          <span className="status-item"><HardDrive size={12} /> WHPX v0.4.0</span>
          <span className="status-sep">|</span>
          <span className="status-item">INSTANCES <strong>{instances.length}</strong></span>
          <span className="status-sep">|</span>
          <span className="status-item">ACTIVE <strong>{runningInstances.length}</strong></span>
          <span className="status-sep">|</span>
          <span className="status-item">VM MEM <strong>{totalVmRam} MB</strong></span>
          <span className="status-sep">|</span>
          <span className="status-item">DAEMON <strong>{daemonRss} MB</strong></span>
        </div>
        <div className="status-item" style={{ color: daemonOk ? 'var(--ok)' : 'var(--err)' }}>
          <CheckCircle2 size={12} /> {daemonOk ? 'OPERATIONAL · ZERO ADS · ZERO TELEMETRY' : 'DAEMON OFFLINE'}
        </div>
      </footer>

      {/* Modals */}
      {showCreate && <CreateDeviceModal onClose={() => setShowCreate(false)} onCreate={handleCreateDevices} />}
      {settingsInst && (
        <DeviceSettingsModal
          instance={settingsInst}
          onClose={() => setSettingsInst(null)}
          onSave={handleSaveInstanceConfig}
          onTrim={async (id) => {
            if (!client) return;
            await client.post(`/api/v1/instances/${id}/trim`);
            notify('Smart memory optimization applied');
          }}
        />
      )}
      {showGlobalSettings && (
        <GlobalSettingsModal
          theme={theme} setTheme={setTheme}
          accent={accent} setAccent={setAccent}
          density={density} setDensity={setDensity}
          minimizeToTray={minimizeToTray} setMinimizeToTray={setMinimizeToTray}
          staggerSecs={staggerSecs} setStaggerSecs={setStaggerSecs}
          arrangement={arrangement} setArrangement={setArrangement}
          instances={instances}
          auditLogs={auditLogs}
          bootstrap={bootstrap}
          onRunWhpxTest={async () => {
            if (!client) return;
            const r = await client.post<any>('/api/v1/whpx/selftest');
            notify(`WHPX OK: ${r.serial_output?.trim()} (${r.vm_exits} exits)`);
          }}
          onClose={() => setShowGlobalSettings(false)}
        />
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
};
