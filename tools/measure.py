"""Windows integration runner. Requires an idle paired MicDeck server on the SSH host."""
import argparse
import os
from pathlib import Path
import shlex
import subprocess
import time

CLOCK = """
import sys,time
for line in sys.stdin:
    print(time.time_ns()//1000,flush=True)
"""
MONITOR = """
import array,os,select,subprocess,time,sys
sources=subprocess.check_output(['pactl','list','short','sources'],text=True)
assert sum(s.split()[1]=='MicDeck' for s in sources.splitlines())==1
proc=subprocess.Popen(['parec','--device=MicDeck','--format=s16le','--channels=1',
                       '--rate=48000','--latency-msec=10','--raw',
                       '--property=node.dont-reconnect=true','--property=node.dont-fallback=true'],stdout=subprocess.PIPE)
try:
    print('READY',flush=True)
    buf=[]
    last=0
    while True:
        data=os.read(proc.stdout.fileno(),960)
        read_us=time.time_ns()//1000
        if not data:
            raise RuntimeError('recorder exited')
        buf.extend(array.array('h',data))
        i=0
        while i+104<=len(buf):
            if buf[i]>22000 and min(buf[i:i+6])>20000:
                seq=sum((buf[i+10+j*4]>0)<<j for j in range(24))
                print(seq,read_us,flush=True)
                i+=104
            else:
                i+=1
        del buf[:i]
        if any(abs(x)>100 for x in array.array('h',data)):
            last=read_us
        if select.select([sys.stdin],[],[],0)[0]:
            print('QUIET',read_us-last,flush=True)
            break
finally:
    proc.terminate()
    proc.wait(timeout=3)
"""

def remote(host, code, limit):
    return subprocess.Popen(['ssh','-o','BatchMode=yes','--',host,
                             f'timeout {limit} python3 -u -c '+shlex.quote(code)],
                            stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)

def clock(host):
    samples=[]
    with remote(host,CLOCK,10) as c:
        for _ in range(40):
            start=time.time_ns()//1000
            c.stdin.write('t\n')
            c.stdin.flush()
            other=int(c.stdout.readline())
            end=time.time_ns()//1000
            samples.append((end-start,other-(start+end)//2))
        c.stdin.close()
        if c.wait()!=0:
            raise RuntimeError('clock probe failed')
    return min(samples)

def stats(name,values):
    values=sorted(values)
    print(f'{name} ms p50={values[len(values)//2]/1000:.2f} p95={values[len(values)*95//100]/1000:.2f}')

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('host')
    p.add_argument('dir',type=Path)
    p.add_argument('address')
    p.add_argument('session',type=int)
    p.add_argument('seconds',type=int,choices=range(3,601),metavar='3..600')
    args=p.parse_args()
    count=args.seconds*100
    env=dict(os.environ,MD_DIR=str(args.dir.resolve()),MD_ADDR=args.address,
             MD_SESSION=str(args.session),MD_COUNT=str(count))
    cmd=['cargo','test','--locked','--release','-p','micdeck']
    subprocess.run(cmd+['--no-run'],check=True)
    before=clock(args.host)
    with remote(args.host,MONITOR,args.seconds+20) as rec:
        if rec.stdout.readline().strip()!='READY':
            raise RuntimeError('recorder not ready')
        import threading
        lines=[]
        reader=threading.Thread(target=lambda:lines.extend(rec.stdout))
        reader.start()
        result=subprocess.run(cmd+['--','--ignored','--exact','checks::timing','--nocapture'],
                              text=True,stdout=subprocess.PIPE,env=env,timeout=args.seconds+12)
        rec.stdin.close()
        reader.join()
        result.check_returncode()
        if rec.wait()!=0:
            raise RuntimeError('monitor failed')
    after=clock(args.host)
    sent={}
    for line in result.stdout.splitlines():
        if line.startswith('STAMP '):
            seq,captured,queued=map(int,line.split()[1:])
            sent[seq]=(captured,queued)
    received={}
    quiet=0
    for line in lines:
        seq,when=line.split()
        if seq=='QUIET':
            quiet=int(when)
        elif int(seq) in received:
            raise RuntimeError('duplicate marker')
        else:
            received[int(seq)]=int(when)
    if list(received)!=sorted(received):
        raise RuntimeError('out-of-order marker')
    matched=sorted(received.keys() & sent.keys())
    capture_gaps=max(sent,default=-1)+1-len(sent)
    print(f'capture queue gaps={capture_gaps}')
    print(f'session={args.session} sent={len(sent)} matched={len(matched)} '
          f'unknown={len(received)-len(matched)} quiet_ms={quiet/1000:.1f}')
    if len(sent)!=count or not matched:
        raise RuntimeError('missing samples')
    stats('capture to send',[q-c for c,q in sent.values()])
    print(f'worst capture to send us={max(q-c for c,q in sent.values())}')
    gaps=[(b-a-1,a) for a,b in zip(matched,matched[1:]) if b>a+1]
    print(f'longest internal gap (frames, after seq)={max(gaps,default=(0,None))}')
    offset=(before[1]+after[1])/2
    error=(max(before[0],after[0])+abs(before[1]-after[1]))/2
    print(f'clock probes (RTT, offset) us {before} {after}, estimated uncertainty {error/1000:.2f} ms')
    if error<5000:
        total=[received[s]-offset-sent[s][0] for s in matched]
        stats('capture to parec read',total)
        width=min(500,len(total)//3)
        if width:
            stats('first window',total[:width])
            stats('last window',total[-width:])
    if capture_gaps or len(matched)<count*0.99 or len(matched)!=len(received) or quiet<250000:
        raise RuntimeError('marker loss, decoding error or mute failure')

if __name__=='__main__':
    main()
