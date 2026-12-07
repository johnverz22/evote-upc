import { spawn } from 'node:child_process';
import { buildServerCommand } from './binary.js';

export interface PtyStep {
  waitFor: string;
  send: string;
}

/**
 * Runs a command under a pseudo-terminal using Python's built-in `pty` module
 * so `rpassword::prompt_password` and stdin prompts work reliably on macOS and Linux.
 */
export async function runWithPty(opts: {
  binaryPath: string;
  serverArgs: string[];
  env: Record<string, string>;
  mountDirs: string[];
  steps: PtyStep[];
  timeoutMs?: number;
}): Promise<{ stdout: string; code: number }> {
  const spec = buildServerCommand({
    binaryPath: opts.binaryPath,
    serverArgs: opts.serverArgs,
    env: opts.env,
    mountDirs: opts.mountDirs,
  });

  // If using docker, replace `-i` with `-it` for pty
  const args =
    spec.command === 'docker'
      ? spec.args.map((a) => (a === '-i' ? '-it' : a))
      : spec.args;

  const pyScript = `
import os, pty, select, subprocess, sys, json, time

cmd = json.loads(os.environ['EVOTE_PTY_CMD'])
steps = json.loads(os.environ['EVOTE_PTY_STEPS'])
timeout = float(os.environ.get('EVOTE_PTY_TIMEOUT', '30'))

master, slave = pty.openpty()
proc = subprocess.Popen(
    cmd,
    stdin=slave,
    stdout=slave,
    stderr=slave,
    close_fds=True,
)
os.close(slave)

buf = b''
full = bytearray()
step_idx = 0
deadline = time.monotonic() + timeout

while True:
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        proc.kill()
        sys.stderr.write(full.decode('utf-8', errors='replace'))
        sys.exit(124)
    r, _, _ = select.select([master], [], [], min(0.2, remaining))
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            chunk = b''
        if not chunk:
            break
        buf += chunk
        full.extend(chunk)
        while step_idx < len(steps):
            needle = steps[step_idx]['waitFor'].encode('utf-8')
            if needle in buf:
                os.write(master, (steps[step_idx]['send'] + '\\n').encode('utf-8'))
                idx = buf.index(needle) + len(needle)
                buf = buf[idx:]
                step_idx += 1
            else:
                break
    elif proc.poll() is not None:
        # Drain remaining output
        while True:
            try:
                r2, _, _ = select.select([master], [], [], 0.05)
                if not r2:
                    break
                chunk = os.read(master, 4096)
                if not chunk:
                    break
                full.extend(chunk)
            except OSError:
                break
        break

os.close(master)
code = proc.wait()
sys.stdout.write(full.decode('utf-8', errors='replace'))
sys.exit(code)
`;

  return new Promise((resolve, reject) => {
    const child = spawn('python3', ['-c', pyScript], {
      env: {
        ...process.env,
        ...spec.env,
        EVOTE_PTY_CMD: JSON.stringify([spec.command, ...args]),
        EVOTE_PTY_STEPS: JSON.stringify(opts.steps),
        EVOTE_PTY_TIMEOUT: String((opts.timeoutMs ?? 30_000) / 1000),
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (d) => {
      stdout += d.toString();
    });
    child.stderr.on('data', (d) => {
      stderr += d.toString();
    });
    child.on('error', reject);
    child.on('close', (code) => {
      if (code === 0) {
        resolve({ stdout, code: 0 });
      } else {
        reject(new Error(`PTY command exited with ${code}:\n${stdout}\n${stderr}`));
      }
    });
  });
}

export async function runOperatorInit(opts: {
  binaryPath: string;
  dataDir: string;
  username: string;
  password: string;
}): Promise<string> {
  const { stdout } = await runWithPty({
    binaryPath: opts.binaryPath,
    serverArgs: ['operator-init'],
    env: { EVOTE_DATA_DIR: opts.dataDir },
    mountDirs: [opts.dataDir],
    steps: [
      { waitFor: 'Operator username:', send: opts.username },
      { waitFor: 'Password', send: opts.password },
      { waitFor: 'Repeat the password:', send: opts.password },
    ],
  });
  return stdout;
}

export async function runKeygen(opts: {
  binaryPath: string;
  keyDir: string;
  passphrase: string;
}): Promise<string> {
  const { stdout } = await runWithPty({
    binaryPath: opts.binaryPath,
    serverArgs: ['keygen', opts.keyDir],
    env: {},
    mountDirs: [opts.keyDir],
    steps: [
      { waitFor: 'Key passphrase', send: opts.passphrase },
      { waitFor: 'Repeat the passphrase:', send: opts.passphrase },
    ],
  });
  return stdout;
}
