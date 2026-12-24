// How the browser tests end what they have started. A server that is told to stop still writes its
// state, and Chrome its profile: a folder may go only when nobody works in it any more. `ok` is the
// function that notes a check: what goes wrong here is a FAIL line of its own, and the run goes on.
import { rmSync } from 'node:fs';

// Waits until the process has ended, `limit` ms at most. Says whether it has.
export async function ended(proc, limit) {
  // One that could not be started has no pid.
  if (proc.pid === undefined || proc.exitCode !== null || proc.signalCode !== null) return true;
  let timer;
  const end = new Promise((r) => proc.once('exit', () => r(true)));
  const late = new Promise((r) => { timer = setTimeout(r, limit, false); });
  const which = await Promise.race([end, late]);
  clearTimeout(timer);
  return which;
}

// Tells the process to stop and waits until it has ended. One that does not is killed.
export async function stop(ok, name, proc, { signal = 'SIGTERM', limit = 10_000 } = {}) {
  proc.kill(signal);
  if (await ended(proc, limit)) return;
  ok(`${name} ends when it is told to`, false, `still there ${limit / 1000} s after ${signal}`);
  proc.kill('SIGKILL');
  if (!await ended(proc, limit)) ok(`${name} can be killed`, false, `pid ${proc.pid}`);
}

// Deletes the folder of processes that have ended.
export function remove(ok, dir) {
  // Programs that ran in the panes of a server may need a moment longer than the server.
  try { rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); } catch (e) { ok(`${dir} can be deleted`, false, String(e)); }
}
