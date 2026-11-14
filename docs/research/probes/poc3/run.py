"""PoC-owned apps only; always restore, close fixtures, and unload via Dock restart."""
import argparse
import ctypes as C
import json
import math
import os
from pathlib import Path
import signal
import socket
import statistics
import subprocess
import time

MAX = 32
MAGIC = 0x4D475033
class Entry(C.Structure):
    _fields_ = [('wid', C.c_uint32), ('pid', C.c_uint32), ('flags', C.c_uint32),
                ('order', C.c_int32), ('x', C.c_double), ('y', C.c_double),
                ('system_alpha', C.c_double), ('alpha', C.c_double)]
class Request(C.Structure):
    _fields_ = [('magic', C.c_uint32), ('command', C.c_uint32), ('count', C.c_uint32),
                ('direct_move', C.c_uint32), ('entries', Entry * MAX)]
class Response(C.Structure):
    _fields_ = [('magic', C.c_uint32), ('status', C.c_int32), ('dock_pid', C.c_int32),
                ('count', C.c_int32), ('build_ns', C.c_double), ('commit_ns', C.c_double),
                ('state', C.c_double * 14)]
lib = C.CDLL('/usr/lib/libSystem.B.dylib')
lib.mach_absolute_time.restype = C.c_uint64
class Timebase(C.Structure):
    _fields_ = [('numer', C.c_uint32), ('denom', C.c_uint32)]
tb = Timebase()
lib.mach_timebase_info(C.byref(tb))

def stats(values):
    values = sorted(values)
    return dict(N=len(values), median=statistics.median(values),
                p95=values[math.ceil(.95*len(values))-1], maximum=max(values)) if values else dict(N=0)

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('runtime', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--skip-ui', action='store_true')
    parser.add_argument('--ui-only', action='store_true')
    parser.add_argument('--policy-only', action='store_true')
    parser.add_argument('--parking-only', action='store_true')
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    processes, manifests, journal = [], [], []
    conn = None
    monitor = None
    saved = False
    connected = False
    had_payload = Path(f'/tmp/meguri-poc3-{os.getuid()}.sock').exists()
    cleanup = {}
    def write(name, data):
        (args.output/name).write_text(json.dumps(data, indent=2))
    def record(label, **data):
        journal.append(dict(label=label, ticks=lib.mach_absolute_time(), **data))
        write('journal.json', journal)
    def exchange(command, entries=(), direct=0):
        q = Request(magic=MAGIC, command=command, count=len(entries), direct_move=direct)
        for i, entry in enumerate(entries):
            q.entries[i] = Entry(**entry)
        begin = lib.mach_absolute_time()
        conn.sendall(bytes(q))
        data = b''
        while len(data) < C.sizeof(Response):
            chunk = conn.recv(C.sizeof(Response)-len(data))
            if not chunk:
                raise RuntimeError('Dock IPC EOF')
            data += chunk
        end = lib.mach_absolute_time()
        r = Response.from_buffer_copy(data)
        result = dict(start=begin, end=end, rtt_ms=(end-begin)*tb.numer/tb.denom/1e6,
                      build_ms=r.build_ns/1e6, commit_ms=r.commit_ns/1e6,
                      state=list(r.state), dock_pid=r.dock_pid, status=r.status)
        if r.magic != MAGIC or r.status:
            raise RuntimeError(result)
        return result
    def pause(seconds):
        deadline = time.monotonic()+seconds
        while time.monotonic() < deadline:
            time.sleep(min(.15, deadline-time.monotonic()))
            exchange(0)
    def state(w):
        return exchange(3, [dict(wid=w['wid'])])['state']
    def action(mode, pid=None, extra=None):
        cmd = [str(args.runtime/'action'), mode]
        if pid is not None:
            cmd.append(str(pid))
        if extra is not None:
            cmd.append(str(extra))
        result = subprocess.run(cmd, capture_output=True, text=True, check=True)
        return int(result.stdout.strip())
    def restore(label):
        exchange(4)
        pause(.08)
        record(label, states={str(w['wid']): state(w) for w in all_windows})
        subprocess.run(['/usr/bin/pgrep', '-x', 'Dock'], check=True, stdout=subprocess.DEVNULL)
    def capture(label):
        subprocess.run(['/usr/sbin/screencapture', '-x', str(args.output/(label+'.png'))], check=True)
    def hide(windows, flags, direct=0):
        return exchange(2, [dict(wid=w['wid'], flags=flags, x=w['bounds'][0],
                                y=-100000, system_alpha=0, order=0) for w in windows], direct)
    try:
        dock_before = int(subprocess.check_output(['/usr/bin/pgrep', '-x', 'Dock']))
        write('environment.json', dict(date=time.strftime('%Y-%m-%dT%H:%M:%S%z'),
              os=subprocess.check_output(['sw_vers'], text=True), dock_before=dock_before,
              timebase=dict(numer=tb.numer, denom=tb.denom), request_size=C.sizeof(Request),
              response_size=C.sizeof(Response)))
        for name, n in [('A', 20), ('B', 2)]:
            directory = args.runtime/name
            directory.mkdir(exist_ok=True)
            (directory/'windows.json').unlink(missing_ok=True)
            log = open(args.output/('fixture-'+name+'.log'), 'w')
            proc = subprocess.Popen([str(args.runtime/f'MeguriP3{name}.app/Contents/MacOS/MeguriP3{name}'), str(directory), str(n)], stdout=log, stderr=log)
            log.close()
            processes.append(proc)
            for _ in range(100):
                if (directory/'windows.json').exists():
                    break
                if proc.poll() is not None:
                    raise RuntimeError('Fixture failed')
                time.sleep(.05)
            manifest = json.loads((directory/'windows.json').read_text())
            assert manifest['pid'] == proc.pid
            manifests.append(manifest)
            write('manifest-'+name+'.json', manifest)
        all_windows = [w for m in manifests for w in m['windows']]
        a, b = manifests
        monitor_log = open(args.output/'monitor.log', 'w')
        monitor = subprocess.Popen([str(args.runtime/'monitor'), str(args.output/'events.csv'),
                    str(args.runtime/'A/windows.json'), str(args.runtime/'B/windows.json')], stderr=monitor_log)
        monitor_log.close()
        conn = socket.socket(socket.AF_UNIX)
        conn.settimeout(3)
        conn.connect(f'/tmp/meguri-poc3-{os.getuid()}.sock')
        connected = True
        exchange(1, [dict(wid=w['wid'], pid=w['pid']) for w in all_windows])
        saved = True
        pause(.3)
        baseline = {str(w['wid']): state(w) for w in all_windows}
        write('baseline.json', baseline)
        def order():
            return json.loads(subprocess.check_output([str(args.runtime/'order')]+[str(m['pid']) for m in manifests]))
        initial_order=order()
        capture('00-baseline')
        w = a['windows'][1]
        if not args.ui_only and not args.policy_only and not args.parking_only:
            for direct in (1, 0):
                for i in range(30):
                    result = hide([w], 1, direct)
                    pause(.025)
                    record(f'move-{direct}-{i}', **result, readback=state(w), wid=w['wid'])
                    exchange(4)
                    pause(.025)
                restore(f'move-{direct}-restored')
            # Batch move/system-alpha and restoration, 20 windows per transaction.
            for i in range(30):
                result = hide(a['windows'], 3)
                pause(.03)
                record(f'batch-{i}', **result, readbacks=[state(item) for item in a['windows']])
                exchange(4)
                pause(.03)
            restore('batch-restored')
            for flags in (1, 3, 8, 11):
                hide(a['windows'], flags)
                timeline=[]
                for delay in (.01,.02,.05,.1,.2,.3):
                    pause(delay);timeline.append(dict(delay=delay,states=[state(item) for item in a['windows']]))
                record(f'challenge-{flags}-timeline',timeline=timeline)
                pause(.1)
                record(f'challenge-{flags}-idle', states=[state(item) for item in a['windows']])
                os.kill(a['pid'], signal.SIGUSR1)  # application order-front + activate
                pause(.4)
                record(f'challenge-{flags}-order-front', states=[state(item) for item in a['windows']])
                os.kill(a['pid'], signal.SIGUSR2)  # explicit application frame write
                pause(.4)
                record(f'challenge-{flags}-frame-write', states=[state(item) for item in a['windows']])
                restore(f'challenge-{flags}-restored')
            for flags in (2, 3, 8, 11):
                action('activate', a['pid']);pause(.2)
                # Keep B below the A click pair so the receiver can be identified.
                exchange(2,[dict(wid=x['wid'],flags=8,order=0) for x in b['windows']])
                before = (args.runtime/'A/clicks.csv').read_text()
                hide([w], flags);pause(.15)
                action('click-fixture');pause(.15)
                after = (args.runtime/'A/clicks.csv').read_text()
                record(f'click-{flags}', coordinate=[280,280], received=after[len(before):], state=state(w))
                capture(f'click-{flags}')
                restore(f'click-{flags}-restored')
        if args.parking_only:
            # This recorded environment has one 3440x1440 display; all fixture sizes are 340x272.
            points=[('top-near',160,-300),('bottom-near',160,1456),('left-near',-356,148),('right-near',3456,148),('top-far',160,-100000)]
            for direct in (1,0):
                for label,x,y in points:
                    result=exchange(2,[dict(wid=item['wid'],flags=1,x=x,y=y) for item in a['windows']],direct)
                    timeline=[]
                    for delay in (.025,.05,.1,.2,.4):
                        pause(delay);timeline.append(dict(delay=delay,states=[state(item) for item in a['windows']]))
                    record(f'parking-{direct}-{label}',**result,timeline=timeline,target=[x,y])
                    restore(f'parking-{direct}-{label}-restored')
        if args.policy_only:
            for i in range(20):
                result=hide(a['windows'],10);pause(.08)
                record(f'order-alpha-{i}',**result,states=[state(item) for item in a['windows']])
                exchange(4);pause(.08)
            action('activate',a['pid']);pause(.2)
            exchange(2,[dict(wid=x['wid'],flags=8,order=0) for x in b['windows']])
            hide([w],10);pause(.4)
            record('order-alpha-idle',state=state(w))
            os.kill(a['pid'],signal.SIGUSR1);pause(.4)
            before=(args.runtime/'A/clicks.csv').read_text()
            action('click-fixture');pause(.2)
            record('order-alpha-app-order',state=state(w),received=(args.runtime/'A/clicks.csv').read_text()[len(before):])
            capture('order-alpha-app-order')
            os.kill(a['pid'],signal.SIGUSR2);pause(.4)
            before=(args.runtime/'A/clicks.csv').read_text()
            action('click-fixture');pause(.2)
            record('order-alpha-app-frame',state=state(w),received=(args.runtime/'A/clicks.csv').read_text()[len(before):])
            restore('order-alpha-restored')
        if not args.skip_ui and not args.parking_only:
            for label, flags in ([('order-alpha',10)] if args.policy_only else [('offscreen',1), ('system-alpha',2), ('order-out',8), ('combined',11)]):
                action('activate', a['pid']);pause(.2)
                action('activate', b['pid']);pause(.2)
                hide(a['windows'],flags);pause(.3)
                action('chooser',extra=args.output/(label+'-cmdtab.png'));pause(.5)
                record(label+'-cmdtab', front=action('front'), states=[state(item) for item in a['windows']])
                # The selected app must still be a PoC app before each fixed gesture.
                hide(a['windows'],flags);pause(.2)
                action('mc');pause(.9);capture(label+'-mc');record(label+'-mc',states=[state(item) for item in a['windows']])
                action('mc');pause(.9)
                action('activate',a['pid']);pause(.3)
                hide(a['windows'],flags);pause(.2)
                action('expose',a['pid']);pause(.9);capture(label+'-expose');record(label+'-expose',states=[state(item) for item in a['windows']])
                action('expose',a['pid']);pause(.9)
                restore(label+'-restored')
            for mode in (() if args.policy_only else ('cmdtab','dock')):
                for i in range(20):
                    action('activate',b['pid']);pause(.25)
                    action('activate',a['pid']);pause(.25)
                    try:
                        start=action(mode,b['pid'] if mode=='dock' else None)
                    except subprocess.CalledProcessError as error:
                        record(f'activation-{mode}-error',error_code=error.returncode)
                        break
                    pause(.25)
                    record(f'activation-{mode}-{i}',start=start,target_pid=b['pid'],front=action('front'))
                restore(mode+'-activation-restored')
        restore('final-restored')
        final={str(w['wid']):state(w) for w in all_windows}
        write('restoration.json',dict(baseline=baseline,final=final,equal=baseline==final,initial_order=initial_order,final_order=order(),order_equal=initial_order==order()))
        # Deliberately test watchdog restoration after a client disconnect.
        hide(a['windows'],11);conn.close();conn=None;saved=False
        time.sleep(.4)
        conn=socket.socket(socket.AF_UNIX);conn.settimeout(3);conn.connect(f'/tmp/meguri-poc3-{os.getuid()}.sock')
        exchange(1,[dict(wid=w['wid'],pid=w['pid']) for w in all_windows]);saved=True
        record('disconnect-restored',states={str(w['wid']):state(w) for w in all_windows})
        hide(a['windows'],11);time.sleep(3.4)
        record('watchdog-eof',eof=conn.recv(1)==b'')
        conn.close();conn=socket.socket(socket.AF_UNIX);conn.settimeout(3);conn.connect(f'/tmp/meguri-poc3-{os.getuid()}.sock')
        exchange(1,[dict(wid=w['wid'],pid=w['pid']) for w in all_windows])
        record('watchdog-restored',states={str(w['wid']):state(w) for w in all_windows})
    finally:
        if conn and connected:
            try:
                if saved: exchange(4)
                exchange(5)
                cleanup['ipc_restore_stop']=True
            except Exception as error:
                cleanup['ipc_error']=str(error)
            conn.close()
        if monitor:
            monitor.terminate()
            monitor.wait(timeout=5)
        for name, proc in zip(('A','B'), processes):
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            cleanup['fixture_'+name+'_exit']=proc.returncode
        # Only the Dock that hosts this payload is restarted, after window restoration.
        try:
            current=int(subprocess.check_output(['/usr/bin/pgrep','-x','Dock']))
            if 'dock_before' in locals() and current==dock_before and had_payload:
                os.kill(current,signal.SIGTERM)
                for _ in range(100):
                    time.sleep(.05)
                    p=subprocess.run(['/usr/bin/pgrep','-x','Dock'],capture_output=True,text=True)
                    if p.returncode==0 and int(p.stdout)!=current:
                        cleanup['dock_after']=int(p.stdout);break
            cleanup['socket_absent']=not Path(f'/tmp/meguri-poc3-{os.getuid()}.sock').exists()
        except Exception as error:
            cleanup['dock_error']=str(error)
        write('cleanup.json',cleanup)
    print(json.dumps(cleanup),flush=True)

if __name__=='__main__':
    main()
