"""Build an independently installable native Markdown formatter using Go's standard library."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import subprocess
import tarfile
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('output', type=Path)
parser.add_argument('--os', choices=['macos', 'linux', 'windows'], default={'Darwin':'macos','Linux':'linux','Windows':'windows'}[platform.system()])
parser.add_argument('--arch', choices=['aarch64', 'x86_64'], default={'arm64':'aarch64','aarch64':'aarch64','amd64':'x86_64','x86_64':'x86_64'}[platform.machine().lower()])
args = parser.parse_args()
if args.output.suffix != '.dsplugin': parser.error('Choose an unused .dsplugin output file.')
with tempfile.TemporaryDirectory() as directory:
    worker = Path(directory) / 'worker'
    env = dict(os.environ, GOOS={'macos':'darwin'}.get(args.os,args.os), GOARCH={'aarch64':'arm64','x86_64':'amd64'}[args.arch], CGO_ENABLED='0', GOPROXY='off', GOTOOLCHAIN='local')
    subprocess.run(['go','build','-trimpath','-buildvcs=false','-ldflags=-s -w','-o',str(worker),'.'], cwd=Path(__file__).resolve().parent,env=env,check=True)
    binary=worker.read_bytes()
    manifest={'apiVersion':1,'id':'org.example.markdown','name':'Markdown table','version':'1.0.0','publisher':'DataStratum SDK example','runtime':'process','entrypoint':'worker','os':args.os,'arch':args.arch,'extension':'md','capabilities':['format-result-page'],'sha256':hashlib.sha256(binary).hexdigest()}
    with args.output.open('xb') as dest, tarfile.open(fileobj=dest,mode='w',format=tarfile.USTAR_FORMAT) as tar:
        for name,body in [('manifest.json',json.dumps(manifest,separators=(',',':')).encode()),('worker',binary)]:
            info=tarfile.TarInfo(name);info.size=len(body);info.mode=0o644;tar.addfile(info,io.BytesIO(body))
print('Wrote',args.output,'SHA-256',hashlib.sha256(args.output.read_bytes()).hexdigest())
