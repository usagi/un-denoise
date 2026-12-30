# Check the paths that would enter version control. This is not a license or content audit.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $paths = @(git ls-files --cached --others --exclude-standard)
    if ($LASTEXITCODE) { throw 'Cannot enumerate candidate files.' }
    $allowed = @(
        '.gitattributes', '.gitignore', 'Cargo.toml', 'Cargo.lock', 'LICENSE', 'README.md',
        'docs/releases/1.0.0-beta.1.md', 'docs/releases/1.0.0.md', 'docs/releases/1.1.0.md', 'docs/architecture.md', 'docs/research.md', '.github/workflows/windows.yml', 'tools/check-public.ps1', 'tools/test-audio.ps1',
        'crates/cli/Cargo.toml', 'crates/cli/src/main.rs', 'crates/cli/src/audio.rs',
        'crates/host/Cargo.toml',
        'crates/host/src/lib.rs',
        'crates/host/src/audio.rs', 'crates/host/src/asio.rs', 'crates/host/src/placement.rs', 'docs/asio-input.md',
        'crates/host/src/record.rs',
        'crates/host/src/scope.rs',
        'crates/host/src/tape.rs',
        'crates/host/src/replay.rs',
        'crates/host/examples/record.rs',
        'crates/service/Cargo.toml',
        'crates/service/src/caption.rs',
        'crates/service/src/lib.rs',
        'crates/service/src/main.rs',
        'crates/service/src/pipe.rs',
        'crates/service/src/protocol.rs',
        'crates/service/src/replay.rs',
        'crates/service/src/service.rs',
        'crates/service/src/settings.rs',
        'crates/service/src/speech.rs',
        'crates/service/src/midi.rs',
        'crates/service/src/tune.rs',
        'crates/tune/Cargo.toml',
        'crates/tune/src/lib.rs',
        'crates/tune/src/pitch.rs',
        'crates/tune/src/notes.rs',
        'crates/tune/src/file.rs',
        'crates/tune/examples/notes.rs',
        'crates/service/tests/service.rs',
        'crates/service/examples/synthetic.rs',
        'crates/desktop/Cargo.toml',
        'crates/desktop/src/main.rs',
        'crates/desktop/src/tray.rs',
        'crates/desktop/src/link.rs',
        'crates/desktop/src/clip.rs',
        'crates/desktop/src/fit.rs',
        'crates/desktop/src/star.rs',
        'crates/desktop/src/view.rs',
        'crates/bright/Cargo.toml',
        'crates/bright/examples/render.rs',
        'crates/bright/src/lib.rs',
        'crates/bright/src/voice.rs',
        'crates/desktop/src/parts.rs',
        'crates/desktop/src/shelf.rs',
        'crates/desktop/src/signin.rs',
        'crates/desktop/src/view/map.rs', 'crates/desktop/src/view/setup.rs', 'crates/desktop/src/view/cable.ps1',
        'crates/desktop/src/trail.rs',
        'crates/desktop/src/widen.rs',
        'crates/desktop/src/words.rs',
        'crates/dpdf/Cargo.toml',
        'crates/dpdf/examples/convert_model/main.rs',
        'crates/dpdf/examples/convert_model/proto.rs',
        'crates/dpdf/examples/levels.rs',
        'crates/dpdf/examples/quiet.rs',
        'crates/dpdf/src/lib.rs',
        'crates/dpdf/src/math.rs',
        'crates/dpdf/src/model.rs',
        'crates/dpdf/src/net.rs',
        'crates/caption/Cargo.toml',
        'crates/caption/build.rs',
        'crates/caption/src/ear.rs',
        'crates/caption/src/fetch.rs',
        'crates/caption/src/lib.rs',
        'crates/caption/src/main.rs',
        'crates/caption/src/page.html',
        'crates/caption/src/parts.rs',
        'crates/caption/src/vosk.rs',
        'crates/caption/src/web.rs',
        'crates/caption/src/whisper.rs',
        'crates/lips/Cargo.toml',
        'crates/lips/src/lib.rs',
        'crates/lips/src/spectrum.rs',
        'crates/lips/src/wire.rs',
        'crates/lips/examples/mouth.rs',
        'crates/mouth/Cargo.toml',
        'crates/mouth/build.rs',
        'crates/mouth/src/frame.rs',
        'crates/mouth/src/main.rs',
        'crates/mouth/tests/link.rs',
        'crates/service/src/avatar.rs',
        'crates/speak/Cargo.toml',
        'crates/speak/build.rs',
        'crates/speak/src/http.rs',
        'crates/speak/src/lib.rs',
        'crates/speak/src/main.rs',
        'crates/speak/src/programs.rs',
        'crates/speak/src/sound.rs',
        'licenses/branding.md', 'licenses/whisper.md',
        'crates/rack/Cargo.toml',
        'crates/rack/examples/faulty.rs',
        'crates/rack/examples/try_plugin.rs',
        'crates/rack/src/lib.rs',
        'crates/rack/src/link.rs',
        'crates/rack/src/main.rs',
        'crates/rack/src/objects.rs',
        'crates/rack/src/rack.rs',
        'crates/rack/src/remote.rs',
        'crates/rack/src/vst.rs',
        'crates/rack/src/window.rs',
        'crates/rack/tests/faults.rs',
        'crates/service/src/clean.rs',
        'crates/xtask/Cargo.toml',
        'crates/xtask/src/main.rs',
        'crates/xtask/src/unpm_pack.rs',
        'assets/un-denoise.ico',
        'crates/desktop/build.rs',
        'crates/rack/build.rs',
        'crates/service/build.rs',
        'docs/images/show-avatar-en.png',
        'docs/images/show-avatar-ja.png',
        'docs/images/show-caption-en.png',
        'docs/images/show-caption-ja.png',
        'docs/images/show-compare-en.png',
        'docs/images/show-compare-ja.png',
        'docs/images/show-drag-en.png',
        'docs/images/show-drag-ja.png',
        'docs/images/show-guard-en.png',
        'docs/images/show-guard-ja.png',
        'docs/images/show-guest-en.png',
        'docs/images/show-guest-ja.png',
        'docs/images/show-speak-en.png',
        'docs/images/show-speak-ja.png',
        'docs/images/show-stars-en.png',
        'docs/images/show-stars-ja.png',
        'docs/images/show-vocal-en.png',
        'docs/images/show-vocal-ja.png',
        'docs/images/show-volume-en.png',
        'docs/images/show-volume-ja.png',
        'docs/images/icon.png',
        'docs/images/manual-tone.png',
        'docs/images/manual-tone-en.png',
        'docs/images/manual-home-en.png',
        'docs/images/manual-home.png',
        'docs/images/manual-cable.png',
        'docs/images/manual-cable-en.png',
        'docs/images/manual-stars-en.png',
        'docs/images/manual-stars.png',
        'docs/images/manual-replay.png',
        'docs/images/manual-guest.png',
        'docs/images/manual-tune.png',
        'docs/images/manual-tune-en.png',
        'docs/images/manual-avatar.png',
        'docs/images/manual-avatar-en.png',
        'docs/images/manual-caption.png',
        'docs/images/manual-speak.png',
        'docs/images/manual-speak-en.png',
        'docs/images/manual-caption-en.png',
        'docs/images/manual-guest-en.png',
        'docs/images/manual-replay-en.png',
        'docs/manual.en.md',
        'docs/manual.ja.md',
        'licenses/DPDFNet.md',
        'licenses/vst3-rs.md',
        'unpm-catalog.toml'
    )
    $diff = Compare-Object -CaseSensitive $allowed $paths
    if ($diff) { throw "Review candidate list before publication: $($diff.InputObject -join ', ')" }
    foreach ($path in $paths) {
        $f = Get-Item -LiteralPath $path -Force
        if ($f.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link $path" }
        if ($f.Length -gt 1MB) { throw "Oversized file $path" }
        if ($path -like '*.png') {
            # Compressed pixels match any pattern by chance. Allow only parts that cannot hold text.
            $b = [IO.File]::ReadAllBytes($f.FullName)
            $at = 8
            while ($at + 12 -le $b.Length) {
                $size = [int]$b[$at] * 16777216 + [int]$b[$at + 1] * 65536 + [int]$b[$at + 2] * 256 + $b[$at + 3]
                $kind = [Text.Encoding]::ASCII.GetString($b, $at + 4, 4)
                if ($kind -cnotin 'IHDR', 'PLTE', 'tRNS', 'IDAT', 'IEND') { throw "Unexpected $kind part in $path" }
                $at += 12 + $size
            }
            if ($kind -cne 'IEND' -or $at -ne $b.Length) { throw "Damaged image or trailing data in $path" }
            continue
        }
        if (Select-String -LiteralPath $path -Pattern '(?i)(?<![a-z0-9])[A-Z]:[\\/]|/Users[/]|/home[/]|BEGIN [A-Z ]*PRIVATE KEY|github[_]pat_|ghp_[a-zA-Z0-9]{20}' -Quiet) {
            throw "Check local path or credential in $path"
        }
    }
    foreach ($name in 'AGENTS.md','adapters/unlink/Cargo.toml','.local/docs/private.md','.local/data/private/input.wav','.local/models/weights.bin','test.wav','test.onnx','test.un54','test.unmodel') {
        git check-ignore --quiet --no-index -- $name
        if ($LASTEXITCODE) { throw "Missing ignore protection for $name" }
    }
    Write-Output "Public candidate paths verified ($($paths.Count) files)."
} finally { Pop-Location }
