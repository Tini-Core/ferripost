#!/usr/bin/env python3
"""Sign a macOS .app bundle inside-out with a certificate from Apple, or ad hoc.

A Developer ID certificate is for apps that others download. An Apple Development
certificate, which Xcode creates, is enough on your own Mac: macOS knows the next
build again, but Apple doesn't notarize the app.

Without a certificate, `--identity -` signs ad hoc: macOS then checks that the app
is complete, but can't name its developer and warns before the first start.

Apple notarization requires every Mach-O executable, library,
nested helper app, and framework inside the bundle to carry a hardened-runtime
signature with a secure timestamp, signed inside-out before the outer .app.

Entitlements (build/entitlements.mac.plist by default) are applied to:
  - the main .app bundle
  - nested .app, .xpc, and .appex bundles
  - standalone Mach-O executables (e.g. Contents/Resources/ferripost-fm)

Shared libraries (.dylib) and nested .framework /
.bundle bundles are signed with hardened runtime and timestamp without
entitlements.
"""

import argparse
import concurrent.futures
import os
from pathlib import Path
import plistlib
import re
import struct
import subprocess
import sys
import time


AD_HOC = '-'
# The name of a certificate from Apple, or the SHA-1 that `security find-identity` shows.
IDENTITY = re.compile(r'(Developer ID Application|Apple Development): .+|[0-9A-Fa-f]{40}')
ROOT = Path(__file__).resolve().parents[1]
DEFAULT_ENTITLEMENTS = ROOT / 'build/entitlements.mac.plist'

THIN_MAGICS = {
    b'\xfe\xed\xfa\xce': '>',
    b'\xce\xfa\xed\xfe': '<',
    b'\xfe\xed\xfa\xcf': '>',
    b'\xcf\xfa\xed\xfe': '<',
}
FAT_MAGIC, FAT_MAGIC_64 = b'\xca\xfe\xba\xbe', b'\xca\xfe\xba\xbf'
MH_EXECUTE, MH_DYLIB, MH_BUNDLE = 2, 6, 8
SIGNABLE = {MH_EXECUTE, MH_DYLIB, MH_BUNDLE}
BUNDLE_SUFFIXES = {'.app', '.framework', '.appex', '.xpc', '.bundle'}
EXECUTABLE_BUNDLE_SUFFIXES = {'.app', '.appex', '.xpc'}
ALLOWED_BUNDLE_ROOTS = {
    Path('Contents/Frameworks'),
    Path('Contents/Helpers'),
    Path('Contents/PlugIns'),
    Path('Contents/XPCServices'),
}


def macho_type(path):
    """Return Mach-O file type (MH_EXECUTE, MH_DYLIB, MH_BUNDLE, ...), or None."""
    try:
        with open(path, 'rb') as stream:
            header = stream.read(32)
            if header[:4] in (FAT_MAGIC, FAT_MAGIC_64):
                count = struct.unpack('>I', header[4:8])[0]
                # Java .class files share 0xcafebabe; valid Mach-O fat binaries have few slices.
                if not 0 < count < 32 or len(header) < 24:
                    return None
                if header[:4] == FAT_MAGIC:
                    offset = struct.unpack('>I', header[16:20])[0]
                else:
                    offset = struct.unpack('>Q', header[16:24])[0]
                stream.seek(offset)
                header = stream.read(16)
            endian = THIN_MAGICS.get(header[:4])
            if endian is None or len(header) < 16:
                return None
            return struct.unpack(endian + 'I', header[12:16])[0]
    except OSError:
        return None


def main_executable(bundle):
    """Return the main executable sealed by a bundle's own signature, or None."""
    if bundle.suffix == '.framework':
        current = bundle / 'Versions/Current'
        base = current.resolve() if current.exists() else bundle
        info, folder = base / 'Resources/Info.plist', base
    else:
        info, folder = bundle / 'Contents/Info.plist', bundle / 'Contents/MacOS'
    if not info.is_file():
        return None
    name = plistlib.loads(info.read_bytes()).get('CFBundleExecutable')
    return folder / name if name else None


def plan(app, entitlements):
    """Plan signing order: (nested Mach-O items, skipped, nested bundles, main app)."""
    main = main_executable(app)
    main_resolved = main.resolve() if main else None
    nested, skipped, bundles = [], [], []

    for directory, folders, files in os.walk(app):
        here = Path(directory)
        for folder in folders:
            path = here / folder
            if path.suffix not in BUNDLE_SUFFIXES or path.is_symlink():
                continue
            rel_parents = set(path.relative_to(app).parents)
            if not (rel_parents & ALLOWED_BUNDLE_ROOTS):
                sys.exit(
                    f'Nested bundle {path} outside Contents/{{Frameworks,Helpers,PlugIns,XPCServices}}; '
                    'extend scripts/sign-app.py.'
                )
            bundle_ent = entitlements if path.suffix in EXECUTABLE_BUNDLE_SUFFIXES else None
            bundles.append((path, bundle_ent))

        for name in files:
            path = here / name
            if path.is_symlink() or (main_resolved and path.resolve() == main_resolved):
                continue
            kind = macho_type(path)
            if kind is None:
                continue
            if kind not in SIGNABLE:
                skipped.append(path)
                continue
            entitlement = entitlements if kind == MH_EXECUTE else None
            nested.append((path, entitlement))

    # Each nested bundle's own CFBundleExecutable is signed when signing that bundle.
    covered = set()
    for bundle_path, _ in bundles:
        exe = main_executable(bundle_path)
        if exe is not None:
            covered.add(exe.resolve())

    nested = [(path, value) for path, value in nested if path.resolve() not in covered]
    nested.sort(key=lambda item: item[0])
    bundles.sort(key=lambda item: (-len(item[0].parts), str(item[0])))
    return nested, skipped, bundles, (app, entitlements)


def codesign(path, entitlements, identity, keychain, attempts=3):
    """Sign one Mach-O binary or bundle with hardened runtime and timestamp."""
    command = [
        '/usr/bin/codesign',
        '--force',
        '--sign',
        identity,
        # Apple's time stamp service only accepts signatures with a certificate.
        '--timestamp=none' if identity == AD_HOC else '--timestamp',
        '--options',
        'runtime',
    ]
    if keychain:
        command += ['--keychain', keychain]
    if entitlements:
        command += ['--entitlements', str(entitlements)]
    for attempt in range(1, attempts + 1):
        result = subprocess.run([*command, str(path)], capture_output=True, text=True)
        if result.returncode == 0:
            return
        if attempt == attempts:
            raise RuntimeError(f'codesign failed for {path}:\n{result.stderr.strip()}')
        time.sleep(2 * attempt)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument('app', type=Path, help='path to the .app bundle to sign in place')
    parser.add_argument(
        '--identity',
        default=os.environ.get('CODESIGN_IDENTITY'),
        help='name or SHA-1 of a certificate from Apple, or - for ad hoc (default: $CODESIGN_IDENTITY)',
    )
    parser.add_argument('--keychain', help='keychain path containing the signing identity')
    parser.add_argument(
        '--entitlements',
        type=Path,
        default=DEFAULT_ENTITLEMENTS,
        help=f'entitlements plist (default: {DEFAULT_ENTITLEMENTS})',
    )
    parser.add_argument('--jobs', type=int, default=os.cpu_count() or 4)
    args = parser.parse_args()

    if not args.identity:
        parser.error('--identity or CODESIGN_IDENTITY is required.')
    if args.identity != AD_HOC and not IDENTITY.fullmatch(args.identity):
        parser.error(
            "The identity has to be a 'Developer ID Application: ...' or "
            "'Apple Development: ...' certificate, its SHA-1, or - for ad hoc."
        )

    app = args.app.resolve(strict=True)
    if app.suffix != '.app' or not (app / 'Contents/Info.plist').is_file():
        parser.error(f'Not an app bundle: {app}')

    entitlements = args.entitlements.resolve(strict=True)

    nested, skipped, bundles, bundle = plan(app, entitlements)
    print(
        f'Signing {len(nested)} nested Mach-O files, '
        f'{len(bundles)} nested bundles, then {app.name}...',
        flush=True,
    )
    for path in skipped:
        print(f'  not signable, left as is: {path.relative_to(app)}')

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for future in [
            pool.submit(codesign, path, item_ent, args.identity, args.keychain)
            for path, item_ent in nested
        ]:
            future.result()

    for path, item_ent in bundles:
        codesign(path, item_ent, args.identity, args.keychain)

    codesign(bundle[0], bundle[1], args.identity, args.keychain)

    subprocess.run(
        ['/usr/bin/codesign', '--verify', '--deep', '--strict', '--verbose=2', str(app)],
        check=True,
    )

    # --deep verification skips Mach-O binaries inside Resources (e.g. ferripost-fm).
    # Verify every signed Mach-O and nested bundle explicitly.
    def verify(path):
        result = subprocess.run(
            ['/usr/bin/codesign', '--verify', '--strict', str(path)],
            capture_output=True,
            text=True,
        )
        return None if result.returncode == 0 else f'{path.relative_to(app)}: {result.stderr.strip()}'

    targets = [path for path, _ in nested] + [path for path, _ in bundles]
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        failures = [msg for msg in pool.map(verify, targets) if msg]
    if failures:
        sys.exit('Signature verification failed:\n' + '\n'.join(failures))

    signer = 'ad hoc' if args.identity == AD_HOC else f'as {args.identity}'
    print(f'Signed {app.name} {signer}.')


if __name__ == '__main__':
    main()
