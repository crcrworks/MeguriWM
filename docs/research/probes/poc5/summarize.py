"""Metadata-only aggregation; never loads or emits event content."""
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
    root=Path(sys.argv[1]);rows=list(csv.DictReader((root/'samples.csv').open()))
    status=list(csv.DictReader((root/'status.csv').open()))
    report={'processing_ns':{}}
    for name,predicate in {
        'synthetic_all':lambda r:r['synthetic']=='1' and r['phase']=='0',
        'synthetic_consumed':lambda r:r['synthetic']=='1' and r['phase']=='0' and r['pass']=='0',
        'synthetic_passed':lambda r:r['synthetic']=='1' and r['phase']=='0' and r['pass']=='1',
        'physical_bound':lambda r:r['synthetic']=='0' and r['binding_id']!='0',
    }.items():
        report['processing_ns'][name]=stats(int(r['processing_ns']) for r in rows if predicate(r))
    for phase in ('0','1','2','3','4','5'):
        rs=[r for r in rows if r['phase']==phase]
        ss=[r for r in status if r['phase']==phase]
        report['phase_'+phase]=dict(samples=len(rs),tagged=sum(r['synthetic']=='1' for r in rs),
            untagged=sum(r['synthetic']=='0' for r in rs),bound=sum(r['binding_id']!='0' for r in rs),
            repeats=sum(r['repeat']=='1' for r in rs),
            secure_samples=sum(s['secure']=='1' for s in ss),status_samples=len(ss),
            enabled_samples=sum(s['tap_enabled']=='1' for s in ss),
            hotkeys=max((int(s['hotkeys']) for s in ss),default=0))
    report['tap']=json.loads((root/'tap-summary.json').read_text())
    report['fixture']=json.loads((root/'final-fixture-state.json').read_text())
    (root/'summary.json').write_text(json.dumps(report,indent=2));print(json.dumps(report,indent=2))
if __name__=='__main__':main()
