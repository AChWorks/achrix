import pathlib,tarfile,io,random
D=pathlib.Path(__file__).parent
for n,k,size in [(64,1,131072),(4096,1,256),(4096,16,256),(16384,1,32)]:
 with tarfile.open(D/f'{n}-{k}.tgz','w:gz',compresslevel=1) as t:
  a=tarfile.TarInfo('media');a.type=tarfile.DIRTYPE;a.mode=0o700;t.addfile(a)
  for i in range(n):
   a=tarfile.TarInfo(f'media/{i:06}.bin')
   if i%k:
    a.type=tarfile.LNKTYPE;a.linkname=f'media/{i-i%k:06}.bin';t.addfile(a)
   else:
    a.size=size;t.addfile(a,io.BytesIO(random.Random(i).randbytes(size)))
