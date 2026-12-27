import { invoke } from '@tauri-apps/api/core';

export interface DaemonConn {
  daemon_url: string;
  token: string;
  auto_started: boolean;
  data_dir: string;
}

export interface LocalApkEntry {
  name: string;
  path: string;
  size_mb: number;
}

export interface InstanceView {
  config: {
    id: string;
    name: string;
    backend: string;
    image_id: string;
    vcpus: number;
    ram_mb: number;
    disk_size_gb: number;
    mode: string;
    graphics: string;
    root_enabled: boolean;
    audio_enabled: boolean;
    group?: string | null;
    tags?: string[];
    display: { width: number; height: number; dpi: number; fps_limit: number; headless: boolean };
    device: { manufacturer: string; model: string; android_version: string; api_level: number };
    network: { adb_bind_address: string; adb_host_port: number; adb_enabled: boolean };
  };
  metrics: {
    pid: number | null;
    state: string;
    cpu_percent: number;
    ram_rss_mb: number;
    disk_overlay_mb: number;
    uptime_secs: number;
    last_boot_ms: number | null;
  };
}

export class AetherClient {
  constructor(
    public baseUrl: string,
    public token: string,
    public dataDir = '',
    public autoStarted = false,
  ) {}

  static async autoConnect(): Promise<AetherClient> {
    try {
      const conn = await invoke<DaemonConn>('get_daemon_connection');
      return new AetherClient(conn.daemon_url, conn.token, conn.data_dir, conn.auto_started);
    } catch {
      const savedTok = localStorage.getItem('aetherdroid_token') || '';
      const savedUrl = localStorage.getItem('aetherdroid_url') || 'http://127.0.0.1:47290';
      return new AetherClient(savedUrl, savedTok);
    }
  }

  private headers(): Record<string, string> {
    return {
      'Content-Type': 'application/json',
      Authorization: `Bearer ${this.token}`,
    };
  }

  async get<T = unknown>(path: string): Promise<T> {
    const res = await fetch(`${this.baseUrl}${path}`, { headers: this.headers() });
    if (!res.ok) throw new Error(`HTTP ${res.status}: ${await res.text()}`);
    return res.json() as Promise<T>;
  }

  async post<T = unknown>(path: string, body?: unknown): Promise<T> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: 'POST',
      headers: this.headers(),
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}: ${await res.text()}`);
    return res.json() as Promise<T>;
  }

  async del(path: string): Promise<void> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: 'DELETE',
      headers: this.headers(),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
  }

  async fetchImageUrl(path: string): Promise<string> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      headers: { Authorization: `Bearer ${this.token}` },
    });
    if (!res.ok) throw new Error(`Image HTTP ${res.status}`);
    const blob = await res.blob();
    return URL.createObjectURL(blob);
  }
}

export async function nativeSetMinimizeToTray(enabled: boolean): Promise<void> {
  try { await invoke('set_minimize_to_tray', { enabled }); } catch {}
}

export async function nativeSetAlwaysOnTop(enabled: boolean): Promise<void> {
  try { await invoke('set_always_on_top', { enabled }); } catch {}
}

export async function nativeSetFullscreen(enabled: boolean): Promise<void> {
  try { await invoke('set_fullscreen', { enabled }); } catch {}
}

export async function nativeSetMiniMode(enabled: boolean): Promise<void> {
  try { await invoke('set_mini_mode', { enabled }); } catch {}
}

export async function nativeListLocalApks(): Promise<LocalApkEntry[]> {
  try { return await invoke<LocalApkEntry[]>('list_local_apks'); } catch { return []; }
}

export async function nativeOpenDataFolder(): Promise<void> {
  try { await invoke('open_data_folder'); } catch {}
}
