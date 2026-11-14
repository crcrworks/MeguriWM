"""PoC 1b: compare bounds read strategies with and without the per-frame Dock commit load.

Each case runs 10 s on the 144 Hz CADisplayLink, keeps every sample, and records
Dock / WindowServer / fixture CPU like PoC 1. Summaries reuse ../poc1/summarize.py.
"""
import argparse, datetime, json, os, pathlib, subprocess, time

# name: (commit mode, read mode, send)
#   read mode 0 = per-window SLSGetWindowBounds x20 (PoC 1 baseline)
#   read mode 1 = one SLSWindowQueryWindows + SLSWindowIteratorGetBounds
#   read mode 2 = no read (cached bounds; the notification-driven design)
CASES = {
    'getter-commit': (0, 0, 1),
    'batch-commit': (0, 1, 1),
    'noread-commit': (0, 2, 1),
    'getter-readonly': (0, 0, 0),
    'batch-readonly': (0, 1, 0),
}
# PoC 4: same per-frame work as batch-commit, CADisplayLink on a dedicated thread at a QoS.
THREAD_CASES = {
    'thread-ui-batch-commit': '0x21',
    'thread-userinit-batch-commit': '0x19',
    'thread-default-batch-commit': '0x15',
    'thread-utility-batch-commit': '0x11',
}


def cpu_times(pids):
    text = subprocess.check_output(['/bin/ps', '-o', 'pid=,time=', '-p', ','.join(map(str, pids))], text=True)
    out = {}
    for line in text.splitlines():
        p, t = line.split()
        parts = t.split(':')
        out[p] = sum(float(v) * 60 ** i for i, v in enumerate(reversed(parts)))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('runtime', type=pathlib.Path)
    ap.add_argument('output', type=pathlib.Path)
    ap.add_argument('--cases', default=','.join(CASES))
    ap.add_argument('--seconds', default='10')
    ap.add_argument('--socket', default=f'/tmp/meguri-poc1-{os.getuid()}.sock')
    args = ap.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    manifest = json.loads((args.runtime / 'windows.json').read_text())
    ids = [w['wid'] for w in manifest['windows']]
    assert len(ids) == 20
    (args.output / 'windows.json').write_text(json.dumps(manifest, indent=2))
    (args.output / 'ids.txt').write_text('\n'.join(map(str, ids)) + '\n')
    dock = int(subprocess.check_output(['/usr/bin/pgrep', '-x', 'Dock']))
    ws = int(subprocess.check_output(['/usr/bin/pgrep', '-x', 'WindowServer']))
    meta = []
    for name in args.cases.split(','):
        env = dict(os.environ)
        if name in THREAD_CASES:
            mode, read_mode, send = CASES['batch-commit']
            env['POC_DL_QOS'] = THREAD_CASES[name]
        else:
            mode, read_mode, send = CASES[name]
            env.pop('POC_DL_QOS', None)
        before = cpu_times([dock, ws, manifest['pid']])
        start = time.monotonic()
        utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
        p = subprocess.run([str(args.runtime / 'client1b'), args.socket, str(args.output / 'ids.txt'), str(manifest['pid']),
                            str(mode), str(args.output / (name + '.csv')), args.seconds, str(read_mode), str(send)],
                           text=True, capture_output=True, env=env)
        wall = time.monotonic() - start
        after = cpu_times([dock, ws, manifest['pid']])
        cpu = {pid: (after[pid] - before[pid]) / wall * 100 for pid in before}
        entry = {'name': name, 'mode': mode, 'read_mode': read_mode, 'send': send, 'dl_qos': env.get('POC_DL_QOS', 'main'), 'utc': utc, 'returncode': p.returncode,
                 'wall_s': wall, 'stdout': p.stdout, 'stderr': p.stderr, 'cpu_ps_pct': cpu,
                 'dock_pid': dock, 'windowserver_pid': ws, 'fixture_pid': manifest['pid']}
        meta.append(entry)
        (args.output / 'metadata.json').write_text(json.dumps(meta, indent=2))
        print(json.dumps(entry), flush=True)
        if p.returncode:
            raise RuntimeError(entry)
        assert int(subprocess.check_output(['/usr/bin/pgrep', '-x', 'Dock'])) == dock
        time.sleep(1)


if __name__ == '__main__':
    main()
