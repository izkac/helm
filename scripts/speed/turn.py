"""Measurements get this computer to themselves; up to two builds share it.
python turn.py <command...>   waits for its turn, runs the command, gives the turn back (also when it is killed).
Compilers and tests (cargo, rustc, npm, node, a test program in deps) count as builds, everything else as a measurement."""
import contextlib,msvcrt,os,shutil,subprocess,sys,time
SLOTS=(0,1); GATE=2   # bytes of the lock file: a build holds one slot, a measurement both; whoever waits holds the gate
@contextlib.contextmanager
def turn(build=False):
    if os.environ.get('QUICKTHORN_SPEED_TURN'): yield; return   # already inside a turn
    d=os.environ['LOCALAPPDATA']+'/quickthorn-speed'; os.makedirs(d,exist_ok=True); told=False; held=[]
    with open(d+'/turn.lock','a+') as f:
        def one(byte,mode):
            f.seek(byte)
            try: msvcrt.locking(f.fileno(),mode,1); return True
            except OSError: return False
        def wait(ready):
            nonlocal told
            while not ready():
                if not told: print('waiting for another build or measurement',file=sys.stderr,flush=True); told=True
                time.sleep(1)
        def slots():
            for s in SLOTS:
                if s not in held and one(s,msvcrt.LK_NBLCK): held.append(s)
                if build and held: return True
            return len(held)==len(SLOTS)
        wait(lambda: one(GATE,msvcrt.LK_NBLCK)); wait(slots); one(GATE,msvcrt.LK_UNLCK)
        os.environ['QUICKTHORN_SPEED_TURN']=str(os.getpid())
        try: yield
        finally:
            del os.environ['QUICKTHORN_SPEED_TURN']
            for s in held: one(s,msvcrt.LK_UNLCK)
if __name__=='__main__':
    what=sys.argv[1]
    build=os.path.basename(what).split('.')[0] in ('cargo','rustc','npm','npx','node') or os.path.basename(os.path.dirname(os.path.abspath(what)))=='deps'
    with turn(build=build): sys.exit(subprocess.run([shutil.which(what+'.cmd') or shutil.which(what) or what,*sys.argv[2:]]).returncode)
