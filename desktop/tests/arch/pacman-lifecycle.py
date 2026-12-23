"""Exercise the Arch package hooks with real pacman in a disposable user namespace."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

desktop = Path(__file__).resolve().parents[2]
arch = desktop / 'packaging/arch'


def run(args, *, check=True):
    result = subprocess.run(args, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if check and result.returncode:
        raise RuntimeError(f'{args!r} failed ({result.returncode}):\n{result.stdout}')
    return result


def write(path, text, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(mode)


def copy_runtime(root):
    (root / 'usr/bin').mkdir(parents=True)
    (root / 'usr/lib').mkdir(parents=True)
    (root / 'usr/lib64').symlink_to('lib')
    for name in ['bin', 'lib', 'lib64']:
        (root / name).symlink_to('usr/bin' if name == 'bin' else 'usr/lib')
    (root / 'usr/bin/sh').symlink_to('bash')
    for name in ['bash', 'readlink', 'rm', 'ln', 'mkdir', 'chmod', 'stat', 'flock', 'rmdir']:
        source = Path('/usr/bin') / name
        shutil.copy2(source, root / 'usr/bin' / name, follow_symlinks=True)
        for token in run(['ldd', str(source)]).stdout.split():
            if token.startswith('/') and Path(token).is_file():
                destination = root / token.lstrip('/')
                destination.parent.mkdir(parents=True, exist_ok=True)
                if not destination.exists():
                    shutil.copy2(token, destination, follow_symlinks=True)
    write(root / 'usr/bin/pacman', '''#!/usr/bin/bash
[[ "$1" == -Q && "$2" == kwin ]] || exit 1
IFS= read -r version < /var/lib/window-warp-test/kwin-version || exit 1
printf 'kwin %s\\n' "$version"
''', 0o755)
    (root / 'dev').mkdir()
    (root / 'dev/null').touch(mode=0o666)
    (root / 'proc').mkdir()
    (root / 'run').mkdir()
    (root / 'var/lib/pacman/local').mkdir(parents=True)
    write(root / 'etc/pacman.conf', '[options]\nArchitecture = x86_64\nSigLevel = Never\n')


def make_package(work, name, version, deps, *, built_for=None, legacy=False):
    stage = work / f'stage-{name}-{version}'
    stage.mkdir()
    info = [f'pkgname = {name}', f'pkgbase = {name}', f'pkgver = {version}',
            'pkgdesc = isolated test package', 'url = https://example.invalid',
            'builddate = 1', 'packager = test', 'size = 1024', 'arch = x86_64',
            'license = custom'] + [f'depend = {dependency}' for dependency in deps]
    write(stage / '.PKGINFO', '\n'.join(info) + '\n')
    if name == 'kwin':
        write(stage / 'usr/bin/kwin_wayland', f'fixture {version}\n', 0o755)
        write(stage / 'var/lib/window-warp-test/kwin-version', version + '\n')
    elif name == 'window-warp':
        plugin = stage / 'usr/lib/qt6/plugins/kwin/plugins/windowwarp_companion.so'
        plugin.parent.mkdir(parents=True)
        if legacy:
            write(plugin, 'old plugin\n')
        else:
            plugin.symlink_to('/run/window-warp/kwin-companion.so')
            write(stage / 'usr/lib/window-warp/kwin/windowwarp_companion.so', 'fixture module\n', 0o755)
            write(stage / 'usr/lib/window-warp/kwin/package-version', built_for + '\n')
            manager = stage / 'usr/lib/window-warp/kwin-companion-manager'
            manager.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(arch / 'kwin-companion-manager', manager)
            manager.chmod(0o755)
            for name in ['50-window-warp-kwin-pre.hook', '90-window-warp-kwin-post.hook']:
                target = stage / 'usr/share/libalpm/hooks' / name
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(arch / name, target)
            unit = stage / 'usr/lib/systemd/system/window-warp-kwin-companion.service'
            unit.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(arch / unit.name, unit)
            wants = unit.parent / 'multi-user.target.wants'
            wants.mkdir()
            (wants / unit.name).symlink_to('../' + unit.name)
            shutil.copy2(arch / 'window-warp.install', stage / '.INSTALL')
    output = work / f'{name}-{version}-x86_64.pkg.tar.zst'
    entries = [item.name for item in stage.iterdir()]
    run(['bsdtar', '--uid', '0', '--gid', '0', '--uname', 'root', '--gname', 'root',
         '-caf', str(output), '-C', str(stage), *entries])
    return output


with tempfile.TemporaryDirectory(prefix='window-warp-pacman-test-') as temporary:
    work = Path(temporary)
    root = work / 'root'
    root.mkdir()
    copy_runtime(root)
    if shutil.which('systemd-analyze'):
        # The host may already have Window Warp installed; leave its unit out
        # of the disposable root so pacman can install the package's own copy.
        shutil.copytree('/usr/lib/systemd/system', root / 'usr/lib/systemd/system', dirs_exist_ok=True,
                        symlinks=True, ignore=shutil.ignore_patterns('window-warp-kwin-companion.service'))
    if len(sys.argv) > 3:
        raise SystemExit('Usage: pacman-lifecycle.py [REAL_WINDOW_WARP_PACKAGE [PREVIOUS_RELEASE_PACKAGE]]')
    real_package = Path(sys.argv[1]).resolve(strict=True) if len(sys.argv) >= 2 else None
    previous_package = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) == 3 else None
    if real_package:
        old_version = run(['bsdtar', '-xOf', str(real_package), 'usr/lib/window-warp/kwin/package-version']).stdout.strip()
        if not old_version or any(character.isspace() for character in old_version):
            raise RuntimeError('The package does not identify its build-time KWin version')
        new_version, later_version = old_version + '.1', old_version + '.2'
    else:
        old_version, new_version, later_version = '6.5.5-3', '6.8.2-2', '6.8.3-1'
    kwin_old = make_package(work, 'kwin', old_version, [])
    kwin_new = make_package(work, 'kwin', new_version, [])
    kwin_later = make_package(work, 'kwin', later_version, [])
    warp_old = make_package(work, 'window-warp', '0.1.6-1', [f'kwin={old_version}'], legacy=True)
    warp_new = real_package or make_package(
        work, 'window-warp', '0.1.6-2', ['kwin'], built_for=old_version)
    warp_rebuilt = make_package(work, 'window-warp', '9999-1', ['kwin'], built_for=new_version)
    pacman = ['unshare', '-Ur', 'pacman', '--root', str(root), '--dbpath', str(root / 'var/lib/pacman'),
              '--config', str(root / 'etc/pacman.conf'), '--noconfirm']
    chroot = ['unshare', '-Ur', 'chroot', str(root)]
    run(pacman + ['-U', str(kwin_old)])
    if real_package:
        dependencies = ['gcc-libs', 'glibc', 'gtk3', 'webkit2gtk-4.1', 'libayatana-appindicator',
                        'qt6-tools', 'sqlite', 'util-linux']
        packages = [make_package(work, dependency, '1-1', []) for dependency in dependencies]
        run(pacman + ['-U', *map(str, packages)])
    run(pacman + ['-U', str(warp_old)])
    blocked = run(pacman + ['-Up', str(kwin_new)], check=False)
    assert blocked.returncode and f'kwin={old_version}' in blocked.stdout, blocked.stdout

    run(pacman + ['-U', str(warp_new)])
    visible = root / 'usr/lib/qt6/plugins/kwin/plugins/windowwarp_companion.so'
    active = root / 'run/window-warp/kwin-companion.so'
    marker = root / 'run/window-warp/updating'
    assert visible.is_symlink() and os.readlink(visible) == '/run/window-warp/kwin-companion.so'
    assert active.is_symlink() and not marker.exists(), 'migration must activate the matching companion'
    if shutil.which('systemd-analyze'):
        run(['systemd-analyze', '--root', str(root), 'verify', '/usr/lib/systemd/system/window-warp-kwin-companion.service'])

    manager = '/usr/lib/window-warp/kwin-companion-manager'
    run(chroot + [manager, 'prepare'])
    assert marker.is_dir() and not active.is_symlink()
    run(chroot + [manager, 'reconcile'])
    assert not active.is_symlink(), 'an interrupted transaction must not reactivate the companion'
    run(chroot + [manager, 'complete'])
    assert active.is_symlink() and not marker.exists()
    for _ in range(5):
        first = subprocess.Popen(chroot + [manager, 'reconcile'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        second = subprocess.Popen(chroot + [manager, 'prepare'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        first_output, _ = first.communicate(timeout=10)
        second_output, _ = second.communicate(timeout=10)
        assert first.returncode == second.returncode == 0, (first_output, second_output)
        assert marker.is_dir() and not active.is_symlink(), 'concurrent reconciliation must not defeat the transaction gate'
        run(chroot + [manager, 'complete'])
        assert active.is_symlink() and not marker.exists()

    run(pacman + ['-U', str(kwin_new)])
    assert visible.is_symlink() and not active.is_symlink() and not marker.exists(), 'KWin upgrade must disable the old companion'
    integrity = run(pacman + ['-Qk', 'window-warp'], check=False)
    assert integrity.returncode == 0, integrity.stdout
    run(pacman + ['-U', str(warp_rebuilt)])
    assert active.is_symlink() and not marker.exists(), 'matching rebuilt package must reactivate the companion'
    old_process = root / 'proc/123'
    old_process.mkdir()
    write(old_process / 'comm', 'kwin_wayland\n')
    write(root / 'usr/bin/old-kwin', 'old compositor\n', 0o755)
    (old_process / 'exe').symlink_to('/usr/bin/old-kwin')
    run(chroot + [manager, 'reconcile'])
    assert not active.is_symlink(), 'a stale running compositor must prevent activation'
    shutil.rmtree(old_process)
    shutil.rmtree(root / 'run/window-warp')
    run(chroot + [manager, 'reconcile'])
    assert active.is_symlink(), 'boot-time reconciliation must restore a matching companion'
    wants = root / 'usr/lib/systemd/system/multi-user.target.wants/window-warp-kwin-companion.service'
    assert wants.is_symlink(), 'the boot-time recovery unit must be enabled by the package'
    active.unlink()
    active.symlink_to('/tmp/unmanaged-plugin')
    blocked = run(pacman + ['-U', str(kwin_later)], check=False)
    assert blocked.returncode and 'unrecognized companion link' in blocked.stdout, blocked.stdout
    assert run(pacman + ['-Q', 'kwin']).stdout.strip() == f'kwin {new_version}'
    active.unlink()
    active.symlink_to('/usr/lib/window-warp/kwin/windowwarp_companion.so')
    run(pacman + ['-R', 'window-warp'])
    assert not visible.is_symlink() and not active.is_symlink() and not marker.exists(), 'removal must clean up the gate'
    print('Pacman lifecycle: old pin, migration, interruption, concurrency, KWin upgrade, rebuild, conflict and removal passed.')
    if previous_package:
        run(pacman + ['-U', str(kwin_old)])
        run(pacman + ['-U', str(previous_package)])
        assert run(pacman + ['-Q', 'window-warp']).stdout.startswith('window-warp 0.1.8-'), 'expected the previous release'
        run(pacman + ['-U', str(real_package)])
        assert run(pacman + ['-Q', 'window-warp']).stdout.startswith('window-warp 0.1.9-'), 'upgrade did not install the candidate'
        assert visible.is_symlink() and active.is_symlink(), 'upgrade did not activate the matching companion'
        assert run(pacman + ['-Qk', 'window-warp'], check=False).returncode == 0
        run(pacman + ['-R', 'window-warp'])
        print('Pacman lifecycle: published 0.1.8 to candidate 0.1.9 upgrade and removal passed.')
