import json, os, pathlib, signal, socket, subprocess, sys, time
from operations import exchange
runtime=pathlib.Path(sys.argv[1]);out=pathlib.Path(sys.argv[2]);out.mkdir(parents=True,exist_ok=True)
log=[];sock=f'/tmp/meguri-poc1-{os.getuid()}.sock'
def session(m,action):
    s=socket.socket(socket.AF_UNIX);s.settimeout(3);s.connect(sock);exchange(s,1,owner_pid=m['pid'],ids=[w['wid'] for w in m['windows']])
    try:action(s,m['windows'][1]['wid'])
    finally:exchange(s,4);s.close()
def record(s,w,label,region='140,130,450,360'):
    time.sleep(.3);r=exchange(s,6,target=w);log.append({'label':label,'response':r});(out/'supplemental.json').write_text(json.dumps(log,indent=2));subprocess.run(['/usr/sbin/screencapture','-x','-R'+region,str(out/(label+'.png'))],check=True)
def primary(s,w):
    m=json.loads((runtime/'windows.json').read_text());pid=m['pid'];record(s,w,'primary-baseline')
    # Demonstrate movement even while the owning app cannot cooperate.
    os.kill(pid,signal.SIGSTOP)
    try:exchange(s,3,target=w,operation=3,method=1,values=[220,600,0]);record(s,w,'owner-stopped-move','180,560,470,370')
    finally:os.kill(pid,signal.SIGCONT)
    exchange(s,4);record(s,w,'owner-resumed-restored')
    exchange(s,3,target=w,operation=3,method=1,values=[220,600,0]);record(s,w,'shadow-baseline','180,560,470,370')
    exchange(s,3,target=w,operation=10,method=1,values=[1]);record(s,w,'shadow-active-inactive-keys','180,560,470,370')
m=json.loads((runtime/'windows.json').read_text());(out/'primary-windows.json').write_text(json.dumps(m,indent=2));session(m,primary)
border=runtime/'borderless';border.mkdir(exist_ok=True)
with (border/'fixture.log').open('w')as f:
    host=subprocess.Popen([str(runtime/'fixture-borderless'),str(border)],stdout=f,stderr=f)
    try:
        for _ in range(100):
            if (border/'windows.json').exists():break
            time.sleep(.02)
        bm=json.loads((border/'windows.json').read_text());(out/'borderless-windows.json').write_text(json.dumps(bm,indent=2))
        def corners(s,w):
            record(s,w,'borderless-baseline')
            for code,name in [(7,'user-radius'),(17,'system-radius')]:
                exchange(s,3,target=w,operation=code,method=1,values=[85]);record(s,w,'borderless-'+name);exchange(s,4);record(s,w,'borderless-'+name+'-restored')
        session(bm,corners)
    finally:
        host.terminate();host.wait(timeout=5)
print(json.dumps({'dock_pid':int(subprocess.check_output(['pgrep','-x','Dock'])),'operations':len(log)}))
