import json,os,pathlib,socket,subprocess,sys
from operations import exchange
runtime=pathlib.Path(sys.argv[1]);out=pathlib.Path(sys.argv[2]);m=json.loads((runtime/'windows.json').read_text());s=socket.socket(socket.AF_UNIX);s.settimeout(3);s.connect(f'/tmp/meguri-poc1-{os.getuid()}.sock')
results=[]
try:
    exchange(s,1,owner_pid=m['pid'],ids=[w['wid'] for w in m['windows']])
    for w in m['windows']:
        r=exchange(s,6,target=w['wid']);v=r['state'];expected=w['bounds']+w['transform']+[w['alpha'],w['level'],w['sublevel']]
        ok=all(abs(a-b)<1e-4 for a,b in zip(v,expected)) and ((r['tags']^w['tags'])&((1<<3)|(1<<11))==0)
        results.append({'wid':w['wid'],'ok':ok,'expected':expected,'actual':v,'tags':r['tags']})
finally:s.close()
observed=json.loads(subprocess.check_output([str(runtime/'observe'),str(m['pid'])]));order=[w['wid'] for w in observed['windows'] if w['wid'] in {w['wid'] for w in m['windows']}];expected_order=[w['wid'] for w in reversed(m['windows'])]
data={'windows':results,'z_order':order,'expected_z_order':expected_order,'ok':all(r['ok'] for r in results) and order==expected_order,'dock_pid':int(subprocess.check_output(['pgrep','-x','Dock']))}
out.write_text(json.dumps(data,indent=2));print(json.dumps({'ok':data['ok'],'count':len(results),'z_order_ok':order==expected_order}))
if not data['ok']:raise SystemExit(1)
