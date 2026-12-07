import { ChildProcess, spawn, execFileSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { buildServerCommand, isElfOnDarwin, resolveBinaryPath } from '../helpers/binary.js';
import { runKeygen, runOperatorInit } from '../helpers/pty.js';

export const DEFAULT_OPERATOR = {
  username: 'op_test',
  password: 'test-operator-password-123',
};

export const DEFAULT_KEY_PASSPHRASE = 'test-key-passphrase-1234';

export interface ServerInstanceOptions {
  withBackupDir?: boolean;
  withKeyDir?: boolean;
  autoInitOperator?: boolean;
  autoKeygen?: boolean;
}

async function getFreePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      if (addr && typeof addr === 'object') {
        const port = addr.port;
        srv.close(() => resolve(port));
      } else {
        srv.close(() => reject(new Error('Could not allocate free port')));
      }
    });
  });
}

export class EvoteServer {
  readonly binaryPath: string;
  readonly rootDir: string;
  readonly dataDir: string;
  readonly keyDir: string;
  readonly backupDir: string;
  readonly port: number;
  readonly baseUrl: string;

  private proc: ChildProcess | null = null;
  private containerName: string | null = null;
  private logs: string[] = [];
  private opts: ServerInstanceOptions;

  private constructor(
    binaryPath: string,
    rootDir: string,
    port: number,
    opts: ServerInstanceOptions
  ) {
    this.binaryPath = binaryPath;
    this.rootDir = rootDir;
    this.dataDir = path.join(rootDir, 'data');
    this.keyDir = path.join(rootDir, 'keys');
    this.backupDir = path.join(rootDir, 'backup');
    this.port = port;
    this.baseUrl = `http://127.0.0.1:${port}`;
    this.opts = opts;
  }

  static async create(opts: ServerInstanceOptions = {}): Promise<EvoteServer> {
    const binaryPath = resolveBinaryPath();
    const rootDir = fs.mkdtempSync(path.join(os.tmpdir(), 'evote-e2e-'));
    const dataDir = path.join(rootDir, 'data');
    const keyDir = path.join(rootDir, 'keys');
    const backupDir = path.join(rootDir, 'backup');
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(keyDir, { recursive: true });
    fs.mkdirSync(backupDir, { recursive: true });

    const port = await getFreePort();
    const srv = new EvoteServer(binaryPath, rootDir, port, {
      withBackupDir: true,
      withKeyDir: true,
      autoInitOperator: true,
      autoKeygen: true,
      ...opts,
    });

    if (srv.opts.autoInitOperator) {
      await runOperatorInit({
        binaryPath,
        dataDir,
        username: DEFAULT_OPERATOR.username,
        password: DEFAULT_OPERATOR.password,
      });
    }

    if (srv.opts.autoKeygen) {
      await runKeygen({
        binaryPath,
        keyDir,
        passphrase: DEFAULT_KEY_PASSPHRASE,
      });
    }

    await srv.start();
    return srv;
  }

  async start(): Promise<void> {
    if (this.proc) {
      throw new Error('Server already running');
    }

    const env: Record<string, string> = {
      EVOTE_ADDR: `127.0.0.1:${this.port}`,
      EVOTE_DATA_DIR: this.dataDir,
      RUST_LOG: 'info',
    };
    if (this.opts.withKeyDir !== false) {
      env.EVOTE_KEY_DIR = this.keyDir;
    }
    if (this.opts.withBackupDir !== false) {
      env.EVOTE_BACKUP_DIR = this.backupDir;
    }

    const mountDirs = [this.dataDir, this.keyDir, this.backupDir];
    const isDocker = isElfOnDarwin(this.binaryPath);
    this.containerName = isDocker
      ? `evote-e2e-${this.port}-${Date.now()}`
      : null;

    const spec = buildServerCommand({
      binaryPath: this.binaryPath,
      serverArgs: [],
      env,
      mountDirs,
      port: this.port,
      containerName: this.containerName ?? undefined,
    });

    this.proc = spawn(spec.command, spec.args, {
      env: isDocker ? process.env : { ...process.env, ...spec.env },
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    this.proc.stdout?.on('data', (d) => {
      this.logs.push(d.toString());
    });
    this.proc.stderr?.on('data', (d) => {
      this.logs.push(d.toString());
    });

    await this.waitForHealth(15_000);
  }

  private async waitForHealth(timeoutMs: number): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (this.proc && this.proc.exitCode !== null) {
        throw new Error(
          `Server exited early with code ${this.proc.exitCode}:\n${this.getLogs()}`
        );
      }
      try {
        const res = await fetch(`${this.baseUrl}/health`);
        if (res.ok && (await res.text()) === 'ok') {
          return;
        }
      } catch {
        // Not listening yet
      }
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`Timed out waiting for ${this.baseUrl}/health:\n${this.getLogs()}`);
  }

  async stop(): Promise<void> {
    if (!this.proc) return;
    const proc = this.proc;
    this.proc = null;

    if (this.containerName) {
      try {
        execFileSync('docker', ['stop', '-t', '2', this.containerName], {
          stdio: 'ignore',
        });
      } catch {
        // Container may have already exited
      }
      this.containerName = null;
    } else {
      proc.kill('SIGINT');
      await new Promise<void>((resolve) => {
        const timer = setTimeout(() => {
          proc.kill('SIGKILL');
          resolve();
        }, 3000);
        proc.once('exit', () => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
  }

  async restart(opts?: Partial<ServerInstanceOptions>): Promise<void> {
    await this.stop();
    if (opts) {
      this.opts = { ...this.opts, ...opts };
    }
    await this.start();
  }

  getLogs(): string {
    return this.logs.join('');
  }

  async dispose(): Promise<void> {
    await this.stop();
    fs.rmSync(this.rootDir, { recursive: true, force: true });
  }
}
