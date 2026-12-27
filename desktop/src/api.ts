import { invoke } from '@tauri-apps/api/core';

export interface DaemonConn {
  daemon_url: string;
  token: string;
  auto_started: boolean;
  data_dir: string;
}

export interface InstanceView {
  config: {
    id: string;
    name: string;
    backend: string;
    image_id: string;
    vcpus: number;
    ram_mb: number;
    mode: string;
    graphics: string;
    root_enabled: boolean;
    audio_enabled: boolean;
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
  constructor(public baseUrl: string, public token: string) {}

  static async autoConnect(): Promise<AetherClient> {
    try {
      const conn = await invoke<DaemonConn>('get_daemon_connection');
      return new AetherClient(conn.daemon_url, conn.token);
    } catch {
      // Fallback when previewed in a browser during Vite dev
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

  async fetchFrameUrl(instanceId: string): Promise<string> {
    const res = await fetch(`${this.baseUrl}/api/v1/instances/${instanceId}/screen.png`, {
      headers: { Authorization: `Bearer ${this.token}` },
    });
    if (!res.ok) throw new Error(`Frame HTTP ${res.status}`);
    const blob = await res.blob();
    return URL.createObjectURL(blob);
  }
}
