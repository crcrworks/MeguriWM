"""Automated fixed-bind tests, followed optionally by physical/Secure Input observations."""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import time

def main():
    ap=argparse.ArgumentParser()
    ap.add_argument('runtime',type=Path)
    ap.add_argument('output',type=Path)
    ap.add_argument('--physical',action='store_true')
    args=ap.parse_args()
    args.output.mkdir(parents=True,exist_ok=False)
    control=args.output.resolve()
    (control/'phase').write_text('0')
    fixture=tap=None
    stages=[]
    def state():
        return json.loads((control/'fixture-state.json').read_text())
    def phase(number,duration):
        (control/'phase').write_text(str(number))
        print('phase',number,'duration',duration,flush=True)
        time.sleep(duration)
        stages.append(dict(phase=number,duration=duration,fixture=state()))
        (control/'stages.json').write_text(json.dumps(stages,indent=2))
    def stimulate(n):
        subprocess.run([str(args.runtime/'stimulate'),str(fixture.pid),str(n)],check=True)
    try:
        (control/'environment.json').write_text(json.dumps(dict(date=time.strftime('%Y-%m-%dT%H:%M:%S%z'),os=subprocess.check_output(['sw_vers'],text=True)),indent=2))
        log=open(control/'fixture.log','w')
        fixture=subprocess.Popen([str(args.runtime/'MeguriP5.app/Contents/MacOS/MeguriP5'),str(control)],stdout=log,stderr=log)
        log.close()
        for _ in range(100):
            if (control/'fixture-state.json').exists():break
            if fixture.poll() is not None:raise RuntimeError('Fixture failed')
            time.sleep(.05)
        if not state()['active']:raise RuntimeError('Fixture is not active')
        log=open(control/'tap.log','w')
        tap=subprocess.Popen([str(args.runtime/'tap'),str(fixture.pid),str(control),str(control/'status.csv')],stdout=log,stderr=log)
        log.close()
        for _ in range(100):
            if (control/'tap-ready').exists():break
            if tap.poll() is not None:raise RuntimeError('Tap creation failed')
            time.sleep(.05)
        stimulate(2000)
        phase(0,.4)
        # Force one real timeout and check subsequent traffic after automatic recovery.
        phase(1,.2)
        stimulate(16)
        time.sleep(2)
        stimulate(100)
        phase(2,.2)
        os.kill(tap.pid,signal.SIGUSR1)
        time.sleep(.3)
        stimulate(100)
        phase(2,.4)
        if args.physical:
            phase(3,25)
            phase(4,25)  # No generated input during this phase.
            phase(5,15)
        else:
            phase(4,3)  # State-only observation, no claim of physical suppression.
            phase(5,.3)
        stages.append(dict(phase='final',fixture=state()))
        (control/'stages.json').write_text(json.dumps(stages,indent=2))
    finally:
        (control/'phase').write_text('6')
        time.sleep(.2)
        if fixture and fixture.poll() is None:
            (control/'final-fixture-state.json').write_text(json.dumps(state(),indent=2))
        if tap and tap.poll() is None:
            tap.terminate();tap.wait(timeout=5)
        if fixture and fixture.poll() is None:
            fixture.terminate();fixture.wait(timeout=5)
        cleanup=dict(fixture_exit=fixture.returncode if fixture else None,tap_exit=tap.returncode if tap else None,
                     dock_pid=subprocess.check_output(['/usr/bin/pgrep','-x','Dock'],text=True).strip())
        (control/'cleanup.json').write_text(json.dumps(cleanup,indent=2))
    print(json.dumps(cleanup),flush=True)

if __name__=='__main__':main()
