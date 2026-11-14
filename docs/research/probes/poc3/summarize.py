"""Recompute nearest-rank p95 from the raw journal and notification stream."""
import csv
import json
import math
from pathlib import Path
import statistics
import sys

def stats(values):
    values=sorted(values)
    return dict(N=len(values),median=statistics.median(values),p95=values[math.ceil(.95*len(values))-1],maximum=max(values)) if values else dict(N=0)

def main():
    root=Path(sys.argv[1]);journal=json.loads((root/'journal.json').read_text())
    events=list(csv.DictReader((root/'events.csv').open()))
    tb=json.loads((root/'environment.json').read_text())['timebase'];scale=tb['numer']/tb['denom']/1e6
    report={}
    for prefix in ('move-1-','move-0-','batch-','order-alpha-'):
        rows=[r for r in journal if r['label'].startswith(prefix) and r['label'][len(prefix):].isdigit()]
        report[prefix]={field:stats(r[field] for r in rows) for field in ('rtt_ms','build_ms','commit_ms')}
        if prefix.startswith('move'):
            lat=[]
            for r in rows:
                matches=[(int(e['ticks'])-r['start'])*scale for e in events if e['kind']=='sls' and e['type']=='806' and int(e['wid'])==r['wid'] and 0< (int(e['ticks'])-r['start'])*scale<25]
                if matches:lat.append(min(matches))
            report[prefix]['first_806_ms']=stats(lat)
            report[prefix]['offscreen_at_readback']=sum(r['readback'][1]==-100000 for r in rows)
    for mode in ('cmdtab','dock'):
        rows=[r for r in journal if r['label'].startswith('activation-'+mode+'-') and 'target_pid' in r]
        report[mode]={'correct_front':sum(r['front']==r['target_pid'] for r in rows),'trials':len(rows)}
        for kind in ('workspace','carbon'):
            lat=[]
            for r in rows:
                matches=[(int(e['ticks'])-r['start'])*scale for e in events if e['kind']==kind and int(e['pid'])==r['target_pid'] and 0<(int(e['ticks'])-r['start'])*scale<250]
                if matches:lat.append(min(matches))
            report[mode][kind+'_ms']=stats(lat)
    (root/'summary.json').write_text(json.dumps(report,indent=2));print(json.dumps(report,indent=2))
if __name__=='__main__':main()
