"""Export human-reviewed store copy and genuine Mac screenshots, without uploading."""
from pathlib import Path
import re
import struct
import tomllib
import zipfile

root = Path(__file__).resolve().parents[2]
version = tomllib.loads((root / 'Cargo.toml').read_text())['workspace']['package']['version']
copy = (root / 'docs/store/listing-copy.md').read_text()
if f'PinPaste {version} Store Listing Copy' not in copy:
    raise SystemExit('Update the listing copy for this version first')
files = {}
for index, store in enumerate(['mac', 'windows'], 1):
    sections = re.split(rf'^### {index}\.[123] .*?\n', copy, flags=re.M)
    if len(sections) != 4:
        raise SystemExit(f'Missing {store} locale or review notes')
    notes, = re.findall(r'```text\n(.*?)\n```', sections[3].split('\n## ', 1)[0], re.S)
    files[f'{store}/review-notes.txt'] = notes
    for section, locale in zip(sections[1:3], ['en-US', 'zh-Hans'], strict=True):
        prefix = f'{store}/{locale}'
        language = 'zh' if locale == 'zh-Hans' else 'en'
        base = f'https://pinpaste.top/{language}/'
        files[f'{prefix}/urls.txt'] = f'{base}\n{base}privacy/\n{base}support/\n'
        fields = re.split(r'^- \*\*[^\n]+\n', section, flags=re.M)[1:]
        schema = ([('name', 30), ('subtitle', 30), ('promotional-text', 170), ('keywords', 100),
                   ('description', 4000), ('release-notes', 4000)] if store == 'mac' else
                  [('name', 256), ('summary', 1000), ('description', 10000), ('features', 200),
                   ('search-terms', 30), ('release-notes', 1500), ('captions', 200)])
        for (key, limit), field in zip(schema, fields, strict=True):
            values = re.findall(r'```text\n(.*?)\n```', field, re.S) or re.findall(r'`([^`\n]+)`', field)
            count = {'features': 20, 'search-terms': 7, 'captions': 5}.get(key, 1)
            if not 1 <= len(values) <= count:
                raise SystemExit(f'{prefix}/{key} invalid field count')
            for value in values:
                if len(value.encode() if key == 'keywords' else value) > limit:
                    raise SystemExit(f'{prefix}/{key} exceeds {limit}')
            files[f'{prefix}/{key}.txt'] = '\n'.join(values)
        if store == 'mac':
            for n in range(1, 5):
                png = root / 'assets/store/mac' / ('en' if locale == 'en-US' else locale) / f'{n:02}.png'
                raw = png.read_bytes()
                if struct.unpack('>IIBB', raw[16:26]) != (2560, 1600, 8, 2):
                    raise SystemExit(f'Unexpected RGB screenshot format in {png}')
                files[f'{prefix}/screenshots/{png.name}'] = raw
out = root / 'target/review' / f'PinPaste-{version}-listings.zip'
out.parent.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED) as archive:
    for path, value in files.items():
        archive.writestr(path, value)
print(f'Prepared {len(files)} entries in {out}. Windows native screenshots still required.')
