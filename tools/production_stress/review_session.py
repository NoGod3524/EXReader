# SPDX-License-Identifier: MIT
"""Verify lifecycle sample sequences and report memory trends without fitting a pass threshold."""
import csv
from hashlib import sha256
import json
from pathlib import Path
from statistics import median, linear_regression
import sys

HOUR = 3600000
ROOT = Path(__file__).resolve().parents[2]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def series(rows, name):
    times = [r['elapsedMs'] for r in rows]
    values = [r[name] for r in rows]
    span = times[-1] - times[0]
    window = min(HOUR, span/2)
    first = median(v for t,v in zip(times,values) if t < times[0]+window)
    last = median(v for t,v in zip(times,values) if t > times[-1]-window)
    result = dict(first=first, last=last, peak=max(values), min=min(values))
    if span>=2*HOUR:
        warm = [(t/HOUR,v) for t,v in zip(times,values) if t>=HOUR]
        result['slope_per_hour_after_first'] = round(linear_regression(*zip(*warm)).slope,4)
        result['hourly'] = [median(v for t,v in zip(times,values) if i*HOUR<=t<(i+1)*HOUR)
                            for i in range(times[-1]//HOUR)]
    return result


def review(folder):
    require(not (folder/'stderr.log').read_bytes(), 'Nonempty stderr')
    raw = (folder/'samples.jsonl').read_bytes()
    header,*events,end = map(json.loads,raw.splitlines())
    require(header['modified']==[] and end.get('phase')=='finished', 'Unclean or incomplete')
    for path,digest in header['hashes'].items():
        target = (ROOT/path).resolve()
        require(target.is_relative_to(ROOT) and sha256(target.read_bytes()).hexdigest()==digest, path)
    process = (folder/'process.csv').read_bytes()
    rows = [{k:int(v) for k,v in r.items()} for r in csv.DictReader(process.decode('ascii').splitlines())]
    samples = [r for r in events if 'phase' in r]
    for group in (rows,samples):
        # The last sample of one phase and the next phase's initial sample
        # can share the same rounded millisecond.
        require(len(group)>1 and all(a['elapsedMs']<b['elapsedMs'] or
                (a['elapsedMs']==b['elapsedMs'] and a.get('phase')!=b.get('phase') and b['count']==0)
                for a,b in zip(group,group[1:])),
                'Missing or unordered observations')
    require(all(r['ports']==0 and 0<r['heap']<=536870912 for r in [*samples,end]), 'Heap or ports')
    mode = header['mode']
    result = dict(mode=mode, head=header['head'], elapsed=end['elapsedMs'],
                  raw_sha256=sha256(raw).hexdigest(), process_sha256=sha256(process).hexdigest(),
                  process_samples=len(rows), memory_samples=len(samples),
                  largest_process_gap_ms=max(b['elapsedMs']-a['elapsedMs'] for a,b in zip(rows,rows[1:])),
                  process_end_delta_ms=end['elapsedMs']-rows[-1]['elapsedMs'])
    if mode=='reading':
        finish = events[-1]
        require(finish['readingMs']>=24*HOUR and end['elapsedMs']>=finish['readingMs'], 'Short session')
        require(all(r['phase']=='reading' for r in samples) and
                [r['count'] for r in samples]==list(range(60,finish['count']+1,60)), 'Missing page samples')
        result.update(finish, largest_60_page_ms=max(b['elapsedMs']-a['elapsedMs']
                                                     for a,b in zip(samples,samples[1:])))
    else:
        require(mode=='cycles', 'Expected cycles')
        goals = dict(openClose=10000,navigate=100000,zoomPan=10000,editSaveReopen=1000,worker=1000)
        for phase,n in goals.items():
            part = [r for r in samples if r['phase']==phase]
            require([r['count'] for r in part]==list(range(0,n+1,n//10)),phase)
            require(len({r['heap'] for r in part[1:]})==1,phase+' heap')
        require([r['count'] for r in samples if r['phase']=='concurrent']==[1,2,4,8], 'Concurrency')
        require(len(next(r['tiles'] for r in events if 'tiles' in r))==16,'Tiles')
        result['goals'] = goals
    result.update({k:series(rows,k) for k in ('handles','privateBytes','workingSetBytes')})
    result.update({k:series(samples,k) for k in ('heap','rss','heapUsed')})
    return result


if __name__=='__main__':
    print(json.dumps(review(Path(sys.argv[1])),indent=2))
