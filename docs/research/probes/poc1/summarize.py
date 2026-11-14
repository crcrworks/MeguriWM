"""Nearest-rank p95, ordinary median, maxima; all raw samples remain in CSV."""
import csv,json,math,pathlib,re,statistics,sys
root=pathlib.Path(sys.argv[1]);summaries=[]
def stats(values):
    a=sorted(values);return {'median_ms':statistics.median(a)/1e6,'p95_ms':a[math.ceil(.95*len(a))-1]/1e6,'max_ms':a[-1]/1e6,'n':len(a)}
for meta in json.loads((root/'metadata.json').read_text()):
    rows=[{k:float(v) for k,v in r.items()} for r in csv.DictReader((root/(meta['name']+'.csv')).open())]
    metrics={k:stats([r[k] for r in rows]) for k in ['read_ns','calc_ns','rtt_ns','build_ns','commit_ns','service_ns','total_ns']}
    metrics['ipc_overhead_ns']=stats([r['rtt_ns']-r['service_ns'] for r in rows])
    intervals=[r['interval_s'] for r in rows if r['interval_s']>0];metrics['interval_ns']=stats([v*1e9 for v in intervals])
    ping=[float(r['rtt_ns'])for r in csv.DictReader((root/(meta['name']+'.csv.ping.csv')).open())];metrics['ping_ns']=stats(ping)
    cpu=re.search(r'client_cpu_pct=([\d.]+) dock_cpu_pct=([\d.]+)',meta['stdout'])
    cpu_factor=meta.get('cpu_counter_correction',1)
    result={**meta,'metrics':metrics,'callback_count':len(rows),'callback_span_s':rows[-1]['timestamp']-rows[0]['timestamp'],'refresh_hz':(len(intervals)/(sum(intervals))),'missing_displaylink_slots':sum(max(0,round(d*144)-1)for d in intervals),'callback_over_budget':sum(r['total_ns']>1e9/144 for r in rows),'callback_deadline_miss':sum(r['callback_now']+r['total_ns']/1e9>r['target_timestamp'] for r in rows),'client_cpu_pct':float(cpu[1])*cpu_factor,'dock_cpu_pct':float(cpu[2])*cpu_factor}
    summaries.append(result)
(root/'summary.json').write_text(json.dumps(summaries,indent=2))
lines=['| method | metric | median ms | p95 ms | max ms | N |','|---|---|---:|---:|---:|---:|']
for s in summaries:
    for k,m in s['metrics'].items():lines.append(f"| {s['name']} | {k} | {m['median_ms']:.6f} | {m['p95_ms']:.6f} | {m['max_ms']:.6f} | {m['n']} |")
(root/'latencies.md').write_text('\n'.join(lines)+'\n')
for s in summaries:
    m=s['metrics']['total_ns'];print(s['name'],f"N={s['callback_count']} total median/p95/max={m['median_ms']:.6f}/{m['p95_ms']:.6f}/{m['max_ms']:.6f} ms gaps={s['missing_displaylink_slots']} deadline={s['callback_deadline_miss']} CPU client/Dock={s['client_cpu_pct']}/{s['dock_cpu_pct']}")
