"""Run each commit mode for 10 seconds; retain every sample and CPU counters."""
import argparse, datetime, json, os, pathlib, re, subprocess, time
MODES={-1:'idle',0:'commit-async',1:'commit-sync',2:'method-1-sync',3:'method-2-async',4:'method-3',5:'method-4',6:'method-3-flush',7:'method-4-flush'}
def cpu_times(pids):
    text=subprocess.check_output(['/bin/ps','-o','pid=,time=','-p',','.join(map(str,pids))],text=True)
    out={}
    for line in text.splitlines():
        p,t=line.split();parts=t.split(':');out[p]=sum(float(v)*60**i for i,v in enumerate(reversed(parts)))
    return out
def main():
    ap=argparse.ArgumentParser();ap.add_argument('runtime',type=pathlib.Path);ap.add_argument('output',type=pathlib.Path);ap.add_argument('--modes',default='-1,0,1,2,3,6,7');ap.add_argument('--socket',default=f'/tmp/meguri-poc1-{os.getuid()}.sock');args=ap.parse_args()
    args.output.mkdir(parents=True,exist_ok=True);manifest=json.loads((args.runtime/'windows.json').read_text());ids=[w['wid'] for w in manifest['windows']];assert len(ids)==20
    (args.output/'windows.json').write_text(json.dumps(manifest,indent=2));(args.output/'ids.txt').write_text('\n'.join(map(str,ids))+'\n')
    dock=int(subprocess.check_output(['/usr/bin/pgrep','-x','Dock']));ws=int(subprocess.check_output(['/usr/bin/pgrep','-x','WindowServer']));meta=[]
    for mode in map(int,args.modes.split(',')):
        name=MODES[mode];before=cpu_times([dock,ws,manifest['pid']]);start=time.monotonic();utc=datetime.datetime.now(datetime.timezone.utc).isoformat()
        p=subprocess.run([str(args.runtime/'client'),args.socket,str(args.output/'ids.txt'),str(manifest['pid']),str(mode),str(args.output/(name+'.csv')),'10'],text=True,capture_output=True)
        wall=time.monotonic()-start;after=cpu_times([dock,ws,manifest['pid']]);cpu={pid:(after[pid]-before[pid])/wall*100 for pid in before}
        entry={'name':name,'mode':mode,'utc':utc,'returncode':p.returncode,'wall_s':wall,'stdout':p.stdout,'stderr':p.stderr,'cpu_ps_pct':cpu,'dock_pid':dock,'windowserver_pid':ws,'fixture_pid':manifest['pid']};meta.append(entry)
        (args.output/'metadata.json').write_text(json.dumps(meta,indent=2));print(json.dumps(entry),flush=True)
        if p.returncode:raise RuntimeError(entry)
        assert int(subprocess.check_output(['/usr/bin/pgrep','-x','Dock']))==dock
if __name__=='__main__':main()
