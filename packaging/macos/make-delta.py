"""Add a Sparkle 2 bundle delta to an unsigned release manifest."""
import hashlib, json, pathlib, subprocess, sys, tempfile
old, new, manifest = map(pathlib.Path, sys.argv[1:])
data = json.loads(manifest.read_bytes())
if not any(a['filename'] == new.name and a['sha256'] == hashlib.sha256(new.read_bytes()).hexdigest() for a in data['artifacts']):
    sys.exit('Missing or mismatched target')
with tempfile.TemporaryDirectory() as tmp:
    def bundle(path, name):
        root = pathlib.Path(tmp) / name
        subprocess.run(['ditto', '-x', '-k', path, root], check=True)
        return root / 'PinPaste.app'
    before, after = bundle(old,'old'), bundle(new,'new')
    version = subprocess.check_output(['plutil','-extract','CFBundleShortVersionString','raw',before/'Contents/Info.plist'],text=True).strip()
    def build_number(app):
        return int(subprocess.check_output(['plutil', '-extract', 'CFBundleVersion', 'raw', app/'Contents/Info.plist']))
    base = build_number(before)
    if base >= build_number(after):
        sys.exit('Increment CFBundleVersion before generating a Sparkle delta')
    patch = manifest.parent / f'{new.name}.from-{version}.sparkle'
    tool = pathlib.Path(__file__).resolve().parents[2] / 'target/Sparkle-2.11.0.tar.xz'
    if hashlib.sha256(tool.read_bytes()).hexdigest() != '34940e60a4f8a0b1c3bcbb8a6ecc15a0708b55d0b667e9a3bfc732df354bb89e':
        sys.exit('Sparkle checksum mismatch')
    subprocess.run(['tar','-xf',tool,'-C',tmp], check=True)
    subprocess.run([pathlib.Path(tmp)/'bin/BinaryDelta','create',before,after,patch],check=True)
    entries = [p for p in data.get('sparkle',[]) if p['filename'] != patch.name]
    if patch.stat().st_size < new.stat().st_size:
        entries.append(dict(filename=patch.name, from_build=base, size_bytes=patch.stat().st_size,sha256=hashlib.sha256(patch.read_bytes()).hexdigest()))
    else:
        patch.unlink()
    data['sparkle'] = entries
    pathlib.Path(str(manifest) + '.sig').unlink(missing_ok=True)
    manifest.write_text(json.dumps(data, indent=2)+'\n')
