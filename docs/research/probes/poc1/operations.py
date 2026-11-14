"""Restricted to fixture windows: capture/operate/read back/restore every item."""
import argparse, ctypes as C, json, os, pathlib, socket, subprocess, time
class Entry(C.Structure):
    _fields_=[('wid',C.c_uint32),('reserved',C.c_uint32),('t',C.c_double*6)]
class Request(C.Structure):
    _fields_=[('magic',C.c_uint32),('command',C.c_uint32),('count',C.c_uint32),('method',C.c_uint32),('operation',C.c_uint32),('target',C.c_uint32),('relative',C.c_uint32),('owner_pid',C.c_uint32),('value',C.c_double*8),('entries',Entry*20)]
class Response(C.Structure):
    _fields_=[('magic',C.c_uint32),('status',C.c_int32),('dock_pid',C.c_int32),('count',C.c_int32),('build_ns',C.c_double),('commit_ns',C.c_double),('service_ns',C.c_double),('state',C.c_double*16),('tags',C.c_uint64)]
assert C.sizeof(Request)==1216 and C.sizeof(Response)==176
def exchange(s,cmd,**kw):
    q=Request(magic=0x4d475031,command=cmd)
    for k,v in kw.items():
        if k=='values':
            for i,a in enumerate(v):q.value[i]=a
        elif k=='ids':
            q.count=len(v)
            for i,w in enumerate(v):q.entries[i].wid=w
        else:setattr(q,k,v)
    s.sendall(bytes(q));data=b''
    while len(data)<C.sizeof(Response):
        part=s.recv(C.sizeof(Response)-len(data))
        if not part:raise RuntimeError('Dock IPC disconnected')
        data+=part
    r=Response.from_buffer_copy(data)
    result={k:getattr(r,k) for k in ('magic','status','dock_pid','count','build_ns','commit_ns','service_ns','tags')};result['state']=list(r.state)
    if r.magic!=0x4d475031 or r.status:raise RuntimeError(result)
    return result
def main():
    ap=argparse.ArgumentParser();ap.add_argument('runtime',type=pathlib.Path);ap.add_argument('output',type=pathlib.Path);ap.add_argument('--socket',default=f'/tmp/meguri-poc1-{os.getuid()}.sock');args=ap.parse_args()
    args.output.mkdir(parents=True,exist_ok=True);m=json.loads((args.runtime/'windows.json').read_text());ids=[w['wid'] for w in m['windows']];w=ids[1];ref=ids[0]
    log=[];s=socket.socket(socket.AF_UNIX);s.settimeout(3);s.connect(args.socket)
    def record(label,data):
        log.append({'label':label,'time':time.time(),**data});(args.output/'operations.json').write_text(json.dumps(log,indent=2));print(label,json.dumps(data),flush=True)
    def observe(label,region='140,130,450,360'):
        time.sleep(.35)
        r=exchange(s,6,target=w);z=json.loads(subprocess.check_output([str(args.runtime/'observe'),str(m['pid'])]));record(label,{'response':r,'observation':z})
        subprocess.run(['/usr/sbin/screencapture','-x','-R'+region,str(args.output/(label+'.png'))],check=True)
    def op(label,code,values,relative=0,region='140,130,450,360'):
        record(label+'-call',exchange(s,3,operation=code,target=w,relative=relative,values=values,method=1));observe(label,region)
    def restore(label):
        exchange(s,4);observe(label)
        # Every item checks Dock remains alive.
        subprocess.run(['/usr/bin/pgrep','-x','Dock'],check=True,stdout=subprocess.DEVNULL)
    try:
        exchange(s,1,owner_pid=m['pid'],ids=ids);observe('00-baseline')
        t=m['windows'][1]['transform'];b=m['windows'][1]['bounds']
        op('01-transform',1,[1.3,0,0,1.3,-(b[0]+45)*1.3,-(b[1]+30)*1.3]);restore('01-restored')
        op('02-alpha',2,[.4]);restore('02-restored')
        op('02-system-alpha-zero',12,[0]);subprocess.run([str(args.runtime/'observe'),'click','280','280'],check=True);time.sleep(.2);record('02-click-zero',{'clicks':(args.runtime/'clicks.csv').read_text()});restore('02-system-restored')
        op('03-move-no-reassociate',3,[220,600,0],region='190,570,450,360');subprocess.run([str(args.runtime/'observe'),'click','330','700'],check=True);time.sleep(.2);record('03-click-no-reassociate',{'clicks':(args.runtime/'clicks.csv').read_text()});restore('03-restored')
        op('03-move-reassociate',3,[220,600,1],region='190,570,450,360');subprocess.run([str(args.runtime/'observe'),'click','330','700'],check=True);time.sleep(.2);record('03-click-reassociate',{'clicks':(args.runtime/'clicks.csv').read_text()});restore('03-reassociated-restored')
        op('04-order-below',4,[-1],ref);restore('04-restored')
        op('04-ordergroup-above',14,[1],ref);restore('04-group-restored')
        op('05-level',5,[3]);restore('05-restored')
        op('05-sublevel',15,[7]);restore('05-sub-restored')
        op('06-sticky',6,[1<<11,1]);restore('06-sticky-restored')
        # Isolate target from overlapping peer, then compare shadows at same placement.
        op('06-shadow-baseline',3,[220,600,0],region='180,560,470,370')
        op('06-no-shadow',6,[1<<3,1],region='180,560,470,370');restore('06-shadow-restored')
        op('07-corner-radius',7,[85]);restore('07-restored')
        op('07-system-corner-radius',17,[85]);restore('07-system-restored')
        op('08-brightness',8,[-.5]);restore('08-restored')
        op('09-warp',9,[65,0]);restore('09-restored')
        op('10-shadow-baseline',3,[220,600,0],region='180,560,470,370')
        op('10-shadow-properties',10,[1],region='180,560,470,370');restore('10-restored')
    finally:
        try:record('final-restore',exchange(s,4))
        finally:s.close()
if __name__=='__main__':main()
