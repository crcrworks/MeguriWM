"""A dead client closes its IPC descriptor: verify the payload restores on EOF."""
import json,os,pathlib,socket,sys,time
from operations import exchange
runtime=pathlib.Path(sys.argv[1]);out=pathlib.Path(sys.argv[2]);m=json.loads((runtime/'windows.json').read_text());w=m['windows'][1];s=socket.socket(socket.AF_UNIX);s.connect(f'/tmp/meguri-poc1-{os.getuid()}.sock')
exchange(s,1,owner_pid=m['pid'],ids=[w['wid']for w in m['windows']]);b=w['bounds'];exchange(s,3,target=w['wid'],operation=1,method=1,values=[1.3,0,0,1.3,-b[0]*1.3,-b[1]*1.3]);changed=exchange(s,6,target=w['wid']);s.close()
time.sleep(.2);s=socket.socket(socket.AF_UNIX);s.connect(f'/tmp/meguri-poc1-{os.getuid()}.sock');exchange(s,1,owner_pid=m['pid'],ids=[w['wid']for w in m['windows']]);restored=exchange(s,6,target=w['wid']);s.close()
ok=all(abs(a-b)<1e-4 for a,b in zip(w['transform'],restored['state'][4:10]));out.write_text(json.dumps({'changed':changed,'restored':restored,'ok':ok},indent=2));print('disconnect restoration:',ok)
if not ok:raise SystemExit(1)
