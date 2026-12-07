import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, '../..');
export const DEFAULT_BINARY_PATH = path.join(REPO_ROOT, 'target/release/server');
export const DOCKER_IMAGE = process.env.EVOTE_E2E_DOCKER_IMAGE || 'evote-e2e-runtime:latest';

export function resolveBinaryPath(): string {
  const p = process.env.EVOTE_SERVER_BIN || DEFAULT_BINARY_PATH;
  if (!fs.existsSync(p)) {
    throw new Error(
      `Release binary not found at ${p}. Build it with: ./scripts/in-rust-container.sh ./scripts/build-release.sh`
    );
  }
  return p;
}

export function isElfOnDarwin(binaryPath: string): boolean {
  if (process.platform !== 'darwin') return false;
  const fd = fs.openSync(binaryPath, 'r');
  try {
    const buf = Buffer.alloc(4);
    fs.readSync(fd, buf, 0, 4, 0);
    return buf[0] === 0x7f && buf[1] === 0x45 && buf[2] === 0x4c && buf[3] === 0x46;
  } finally {
    fs.closeSync(fd);
  }
}

export interface CommandSpec {
  command: string;
  args: string[];
  env: Record<string, string>;
}

const CONTAINER_LOOPBACK_WRAPPER = `
use strict;
use warnings;
use IO::Socket::INET;
use POSIX qw(WNOHANG);

my $outer = int($ENV{EVOTE_OUTER_PORT});
my $inner = $outer < 55000 ? $outer + 10000 : $outer - 10000;

$SIG{CHLD} = sub { while (waitpid(-1, WNOHANG) > 0) {} };

my $server_pid = fork();
die "fork failed: $!" unless defined $server_pid;
if ($server_pid == 0) {
  $ENV{EVOTE_ADDR} = "127.0.0.1:$inner";
  exec(@ARGV) or die "exec failed: $!";
}

$SIG{TERM} = sub { kill 'TERM', $server_pid; exit 0; };
$SIG{INT}  = sub { kill 'INT',  $server_pid; exit 0; };

my $srv = IO::Socket::INET->new(
  LocalAddr => '0.0.0.0',
  LocalPort => $outer,
  Proto     => 'tcp',
  Listen    => 128,
  ReuseAddr => 1,
) or die "listen failed: $!";

while (my $client = $srv->accept()) {
  my $cpid = fork();
  if (!defined $cpid) { close $client; next; }
  if ($cpid == 0) {
    close $srv;
    my $up = IO::Socket::INET->new(PeerAddr => '127.0.0.1', PeerPort => $inner, Proto => 'tcp', Timeout => 5);
    if (!$up) { close $client; exit 0; }
    my $ppid = fork();
    if ($ppid == 0) {
      while (sysread($client, my $buf, 65536) > 0) { syswrite($up, $buf); }
      exit 0;
    } else {
      while (sysread($up, my $buf, 65536) > 0) { syswrite($client, $buf); }
      kill 'TERM', $ppid;
      exit 0;
    }
  }
  close $client;
}
`;

export function buildServerCommand(opts: {
  binaryPath: string;
  serverArgs: string[];
  env: Record<string, string>;
  mountDirs: string[];
  port?: number;
  containerName?: string;
}): CommandSpec {
  if (!isElfOnDarwin(opts.binaryPath)) {
    return {
      command: opts.binaryPath,
      args: opts.serverArgs,
      env: opts.env,
    };
  }

  const dockerArgs = ['run', '--rm', '-i'];
  if (opts.containerName) {
    dockerArgs.push('--name', opts.containerName);
  }
  if (opts.port !== undefined) {
    dockerArgs.push('-p', `127.0.0.1:${opts.port}:${opts.port}`);
    dockerArgs.push('-e', `EVOTE_OUTER_PORT=${opts.port}`);
  }
  const relBin = path.relative(REPO_ROOT, opts.binaryPath);
  const containerBin = relBin.startsWith('..') ? opts.binaryPath : `/workspace/${relBin}`;
  dockerArgs.push('-v', `${REPO_ROOT}:/workspace:ro`);

  const seen = new Set<string>();
  for (const dir of opts.mountDirs) {
    if (!seen.has(dir)) {
      seen.add(dir);
      dockerArgs.push('-v', `${dir}:${dir}`);
    }
  }

  for (const [k, v] of Object.entries(opts.env)) {
    dockerArgs.push('-e', `${k}=${v}`);
  }

  if (opts.port !== undefined) {
    const outer = opts.port;
    const inner = outer < 55000 ? outer + 10000 : outer - 10000;
    dockerArgs.push(
      DOCKER_IMAGE,
      'sh',
      '-c',
      `socat TCP-LISTEN:${outer},bind=0.0.0.0,fork,reuseaddr TCP:127.0.0.1:${inner} & SOCAT_PID=$!; trap 'kill $SOCAT_PID 2>/dev/null || true' EXIT; EVOTE_ADDR=127.0.0.1:${inner} exec "$0" "$@"`,
      containerBin,
      ...opts.serverArgs
    );
  } else {
    dockerArgs.push(DOCKER_IMAGE, containerBin, ...opts.serverArgs);
  }

  return {
    command: 'docker',
    args: dockerArgs,
    env: {},
  };
}
