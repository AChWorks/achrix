import os,fcntl,tempfile
with tempfile.TemporaryDirectory() as p:
 a=os.open(p,os.O_RDONLY|os.O_CLOEXEC)
 fcntl.flock(a,fcntl.LOCK_SH)
 read,write=os.pipe()
 child=os.fork()
 if child==0:
  os.close(write)
  os.read(read,1)
  os._exit(0)
 os.close(read)
 os.close(a)
 b=os.open(p,os.O_RDONLY|os.O_CLOEXEC)
 try:
  fcntl.flock(b,fcntl.LOCK_EX|fcntl.LOCK_NB)
  raise AssertionError("unexpected exclusive lease while child holds inherited description")
 except BlockingIOError:
  print("Verified: CLOEXEC does not release inherited flock before child exec/exit.")
 finally:
  os.write(write,b"x");os.close(write);os.waitpid(child,0)
 fcntl.flock(b,fcntl.LOCK_EX|fcntl.LOCK_NB)
 print("Verified: exclusive lease succeeds once inherited reference is gone.")
 os.close(b)
