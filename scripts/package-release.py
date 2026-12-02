"""Smoke-test and archive the native Nibble binary for a release runner."""

import gzip
import os
import shutil
import socket
import subprocess
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


def smoke_test(binary: Path) -> None:
    subprocess.run([binary, '--version'], check=True)
    subprocess.run([shutil.which('git') or 'git', '--version'], check=True)
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(('127.0.0.1', 0))
        port = listener.getsockname()[1]

    with tempfile.TemporaryDirectory(prefix='nibble-release-') as scratch:
        log_path = Path(scratch) / 'nibble.log'
        env = {
            **os.environ,
            'NIBBLE_DATA_DIR': str(Path(scratch) / 'data'),
            'NIBBLE_HTTP_HOST': '127.0.0.1',
            'NIBBLE_HTTP_PORT': str(port),
            'NIBBLE_SSH_GIT_ENABLED': 'disabled',
        }
        with log_path.open('wb') as log, subprocess.Popen(
            [binary], env=env, stdout=log, stderr=subprocess.STDOUT,
        ) as process:
            try:
                base = f'http://127.0.0.1:{port}'
                end = time.monotonic() + 20
                while process.poll() is None and time.monotonic() < end:
                    try:
                        with urlopen(f'{base}/healthcheck', timeout=2) as health:
                            if health.status == 200:
                                break
                    except (URLError, TimeoutError):
                        time.sleep(0.25)
                else:
                    raise RuntimeError(log_path.read_text(errors='replace'))
                with urlopen(base, timeout=2) as page:
                    if b'Nibble' not in page.read():
                        raise RuntimeError('HTTP home does not contain the embedded Nibble web build')
            finally:
                if process.poll() is None:
                    process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()


def main() -> None:
    target = os.environ['TARGET']
    platform = os.environ['PLATFORM']
    tag = os.environ['RELEASE_TAG']
    windows = platform.startswith('windows-')
    binary_name = 'nibble.exe' if windows else 'nibble'
    binary = Path('target', target, 'release', binary_name).resolve()
    license_file = Path('LICENSE')
    smoke_test(binary)

    output = Path('release-assets')
    output.mkdir(exist_ok=True)
    stem = f'nibble-{tag}-{platform}'
    items = {binary_name: binary, 'LICENSE': license_file}
    if windows:
        with zipfile.ZipFile(output / f'{stem}.zip', 'w') as archive:
            for name, path in items.items():
                entry = zipfile.ZipInfo(name)
                entry.compress_type = zipfile.ZIP_DEFLATED
                with path.open('rb') as data, archive.open(entry, 'w') as stored:
                    shutil.copyfileobj(data, stored)
        return

    with (output / f'{stem}.tar.gz').open('wb') as compressed:
        with gzip.GzipFile(filename='', mode='wb', fileobj=compressed, mtime=0) as stream:
            with tarfile.open(fileobj=stream, mode='w|') as archive:
                for name, path in items.items():
                    entry = tarfile.TarInfo(name)
                    entry.size = path.stat().st_size
                    entry.mode = 0o755 if name == binary_name else 0o644
                    with path.open('rb') as data:
                        archive.addfile(entry, data)


if __name__ == '__main__':
    main()
