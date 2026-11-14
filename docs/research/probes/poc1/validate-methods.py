"""Reject fast no-op paths using transform readback plus a captured frame."""
import argparse,json,os,pathlib,socket,subprocess,time
from operations import Request,exchange
ap=argparse.ArgumentParser();ap.add_argument('runtime',type=pathlib.Path);ap.add_argument('output',type=pathlib.Path);ap.add_argument('--modes',default='0,1,2,3,4,5,6,7');args=ap.parse_args();args.output.mkdir(parents=True,exist_ok=True)
m=json.loads((args.runtime/'windows.json').read_text());results=[]
for method in map(int,args.modes.split(',')):
    s=socket.socket(socket.AF_UNIX);s.settimeout(3);s.connect(f'/tmp/meguri-poc1-{os.getuid()}.sock');exchange(s,1,owner_pid=m['pid'],ids=[w['wid']for w in m['windows']])
    try:
        q=Request(magic=0x4d475031,command=2,count=20,method=method)
        for i,w in enumerate(m['windows']):q.entries[i].wid=w['wid'];q.entries[i].t[:]=w['transform']
        b=m['windows'][1]['bounds'];wanted=[1.3,0,0,1.3,-(b[0]+45)*1.3,-(b[1]+30)*1.3];q.entries[1].t[:]=wanted
        s.sendall(bytes(q));buf=b''
        while len(buf)<176:
            part=s.recv(176-len(buf))
            if not part:raise RuntimeError('disconnected')
            buf+=part
        time.sleep(.3);r=exchange(s,6,target=m['windows'][1]['wid']);subprocess.run(['/usr/sbin/screencapture','-x','-R140,130,450,360',str(args.output/f'method-{method}.png')],check=True)
        results.append({'protocol_method':method,'wanted':wanted,'response':r,'applied':all(abs(a-b)<.001 for a,b in zip(wanted,r['state'][4:10]))})
    finally:exchange(s,4);s.close()
(args.output/'windows.json').write_text(json.dumps(m,indent=2));(args.output/'validation.json').write_text(json.dumps(results,indent=2));print([(r['protocol_method'],r['applied'])for r in results])
