#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Collect published inputs in Actions; discovery never runs the engine."""
import argparse
from datetime import timezone
from email.utils import parsedate_to_datetime
import hashlib
from html.parser import HTMLParser
import json
from pathlib import Path
import subprocess
import time
import urllib.error
import urllib.request
import zipfile
import xml.etree.ElementTree as ET


def sha(data):
    return hashlib.sha256(data).hexdigest()


class PolicyText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.words = []

    def handle_data(self, data):
        self.words.append(data)


def retry_delay(value, attempt):
    if value is not None:
        value = value.strip()
        try:
            if value.isascii() and value.isdigit():
                return float(value)
            date = parsedate_to_datetime(value)
            return max(0, date.replace(tzinfo=date.tzinfo or timezone.utc).timestamp() - time.time())
        except (ValueError, TypeError, OverflowError):
            pass
    return 2 ** (attempt + 1)


def fetch(url, limit):
    if not url.startswith('https://'):
        raise ValueError('HTTPS required')
    request = urllib.request.Request(url, headers={'User-Agent': 'EXReader-reading-corpus/1 (compatibility research)'})
    deadline = time.monotonic() + 180
    for attempt in range(4):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('Download retry window exhausted')
        try:
            with urllib.request.urlopen(request, timeout=min(60, remaining)) as response:
                if not response.url.startswith('https://'):
                    raise ValueError('HTTPS redirect required')
                data = response.read(limit + 1)
                if len(data) > limit:
                    raise ValueError('Declared download bound exceeded')
                return data, response.url
        except urllib.error.HTTPError as error:
            if not error.url.startswith('https://'):
                raise ValueError('HTTPS redirect required') from error
            if error.code != 429 or attempt == 3:
                raise
            delay = retry_delay(error.headers.get('Retry-After'), attempt)
            if delay >= deadline - time.monotonic():
                raise
            error.close()
            print(json.dumps({'collection_retry': {'url': url, 'status': 429, 'attempt': attempt + 1,
                                                   'delay_seconds': delay}}), flush=True)
            time.sleep(delay)


# www.gutenberg.org has answered GitHub-hosted runners with 403 since 2026-11-15
# and with whole-site 503 during outages. The Project Gutenberg Literary Archive
# Foundation mirror serves the same /cache/epub/<n>/ files. Content identity is
# unaffected: frozen mode still requires the fetched bytes to match the pinned
# sha256/size below, so a mirror that disagrees is rejected rather than accepted,
# and retrieved_url records which host actually answered.
GUTENBERG_MIRRORS = {'https://www.gutenberg.org/cache/epub/': 'https://gutenberg.pglaf.org/cache/epub/'}
MIRROR_STATUSES = frozenset({403, 503})


def fetch_mirrored(url, limit, reason):
    try:
        return fetch(url, limit)
    except urllib.error.HTTPError as error:
        mirror = next((target + url[len(prefix):] for prefix, target in GUTENBERG_MIRRORS.items()
                       if url.startswith(prefix)), None)
        if error.code not in MIRROR_STATUSES or mirror is None:
            raise
        error.close()
        print(json.dumps({'gutenberg_mirror': {'url': url, 'status': error.code,
                                               'mirror': mirror, 'reason': reason}}), flush=True)
        time.sleep(0.5)
        return fetch(mirror, limit)


def fetch_document(url, limit):
    return fetch_mirrored(url, limit, 'document')


def frozen_document(entry):
    # These immutable Git objects retain the registered editions after publisher regeneration.
    snapshots = {
        'pg11-alice': ('eed3a225c3e76fdcbc7292069d5712acbe191708',
                       'evidence/dfinal-b-budget-security-20261114/frozen-books/pg11.epub'),
        'pg84-frankenstein': ('037df9d34cbd290b3f6b5b2a9ce6eaa9f3e48f8c', 'tools/reading_corpus/frozen/epub/pg84.epub'),
        'pg1342-pride': ('037df9d34cbd290b3f6b5b2a9ce6eaa9f3e48f8c', 'tools/reading_corpus/frozen/epub/pg1342.epub'),
    }
    limit = entry['limits']['download_bytes']
    if entry['id'] in snapshots:
        commit, path = snapshots[entry['id']]
        return fetch(f'https://raw.githubusercontent.com/NoGod3524/EXReader/{commit}/{path}', limit)
    if entry['id'] == 'pg2701-moby':
        path = Path(__file__).resolve().parents[2] / 'tests/reading_real_e1/inputs/pg2701.epub'
        with path.open('rb') as stream:
            return stream.read(limit + 1), path.as_uri()
    return fetch_document(entry['source_url'], limit)


def fetch_license(url, limit):
    return fetch_mirrored(url, limit, 'license')


def structure(path, entry):
    # Independent source inspection only: no SDK outcomes influence selection.
    if entry['format'] == 'EPUB':
        with zipfile.ZipFile(path) as book:
            root = ET.fromstring(book.read('META-INF/container.xml'))
            opf = next(x.attrib['full-path'] for x in root.iter() if x.tag.endswith('rootfile'))
            package = ET.fromstring(book.read(opf))
            items = [x for x in package.iter() if x.tag.endswith('}item')]
            return {'spine_items': sum(x.tag.endswith('}itemref') for x in package.iter()),
                    'image_items': sum(x.attrib.get('media-type', '').startswith('image/') for x in items),
                    'largest_archive_member_bytes': max(x.file_size for x in book.infolist()),
                    'rights': [x.text for x in package.iter() if x.tag.endswith('}rights')]}
    proc = subprocess.run(['pdfinfo', str(path)], capture_output=True, text=True, timeout=30)
    if proc.returncode:
        raise ValueError('Independent pdfinfo failed')
    return {'pdfinfo': proc.stdout}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('mode', choices=['discover', 'collect', 'cached', 'frozen'])
    p.add_argument('manifest', type=Path)
    p.add_argument('output', type=Path)
    a = p.parse_args()
    if a.output.exists():
        p.error('Choose a new output; previous failures are retained')
    a.output.mkdir(parents=True)
    manifest_bytes = a.manifest.read_bytes()
    manifest = json.loads(manifest_bytes)
    records, failures, hashes = [], [], set()
    inputs, origins, registry = {}, {}, None
    if a.mode == 'cached':
        from frozen import REGISTRY, recover
        try:
            registry = json.loads(REGISTRY.read_bytes())
            inputs, origins, registry = recover(manifest_bytes)
        except Exception as error:
            failure = {'id': 'raw-input-archive', 'error_type': type(error).__name__, 'error': str(error)}
            result = dict(manifest, files=[], complete=False, target=len(manifest['files']),
                          collection_failures=[failure], raw_input_archive=registry,
                          original_manifest_sha256=sha(manifest_bytes), engine_executed=False)
            (a.output / 'manifest.json').write_text(json.dumps(result, indent=2, ensure_ascii=False) + '\n')
            print(json.dumps({'collection_failure': failure, 'collection_complete': False,
                              'collected': 0, 'required': len(manifest['files']), 'engine_executed': False}), flush=True)
            return 1
    for original in manifest['files']:
        entry = dict(original)
        relative = Path(entry['path'])
        if relative.is_absolute() or '..' in relative.parts:
            raise ValueError('Unsafe manifest path')
        folder = a.output / 'assets'
        target = folder / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        observed = None
        try:
            if a.mode == 'cached':
                data = inputs[entry['path']]
                final_url = (f"https://api.github.com/repos/{registry['repository']}/actions/artifacts/"
                             f"{registry['artifact_id']}/zip#inputs/assets/{entry['path']}")
                entry['input_origin'] = dict(origins[entry['path']], artifact_id=registry['artifact_id'])
            elif a.mode == 'frozen':
                data, final_url = frozen_document(entry)
            else:
                time.sleep(0.5)
                data, final_url = fetch_document(entry['source_url'], entry['limits']['download_bytes'])
            observed = {'sha256': sha(data), 'size': len(data), 'final_url': final_url}
            if a.mode != 'discover' and (sha(data) != entry['sha256'] or len(data) != entry['size']):
                raise ValueError('Frozen source identity changed')
            if sha(data) in hashes:
                raise ValueError('Duplicate document content')
            hashes.add(sha(data))
            target.write_bytes(data)
            time.sleep(0.5)
            rights, rights_url = fetch_license(entry['license_url'], 4 * 1024 * 1024)
            evidence = a.output / 'licenses' / (entry['id'] + '.txt')
            evidence.parent.mkdir(exist_ok=True)
            evidence.write_bytes(rights)
            policy = PolicyText()
            policy.feed(rights.decode('utf-8'))
            policy_text = ' '.join(' '.join(policy.words).split())
            if a.mode != 'discover' and not all(term in policy_text for term in entry['license_required_terms']):
                raise ValueError('Required license terms absent from current publisher policy')
            entry.update(sha256=sha(data), size=len(data), bytes=len(data),
                         retrieved_url=final_url, retrieved_license_url=rights_url,
                         source_structure=structure(target, entry))
            entry['observed_license_sha256'] = sha(rights)
            if a.mode == 'discover':
                entry['license_sha256'] = sha(rights)
            records.append(entry)
            print(json.dumps({'asset': entry}, ensure_ascii=False), flush=True)
        except Exception as error:
            failure = {'id': entry['id'], 'error_type': type(error).__name__, 'error': str(error)}
            if observed is not None:
                failure['observed_source'] = observed
            failures.append(failure)
            print(json.dumps({'collection_failure': failure}), flush=True)
    result = dict(manifest, files=records, complete=not failures,
                  target=len(manifest['files']), collection_failures=failures,
                  original_manifest_sha256=sha(manifest_bytes), engine_executed=False)
    if registry is not None:
        result['raw_input_archive'] = registry
    (a.output / 'manifest.json').write_text(json.dumps(result, indent=2, ensure_ascii=False) + '\n')
    print(json.dumps({'collection_complete': not failures, 'collected': len(records),
                      'required': len(manifest['files']), 'engine_executed': False}), flush=True)
    return 0 if not failures else 1


if __name__ == '__main__':
    raise SystemExit(main())
