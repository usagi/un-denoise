# Offline regression only. No microphone, UI, playback or live service.
param([string] $Model, [string] $Wet)
$ErrorActionPreference = 'Stop'
$oldModel = $env:UN_DENOISE_TEST_MODEL
$oldWet = $env:UN_DENOISE_TEST_WET
function Invoke-AudioCargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "cargo failed: $args" }
}
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $flags = @('--release','--locked','--offline','-j','3')
    Invoke-AudioCargo build @flags -p undenoise-rack --example faulty
    Invoke-AudioCargo test @flags -p undenoise-rack --test faults
    Invoke-AudioCargo test @flags -p undenoise-host --lib mute
    Invoke-AudioCargo test @flags -p undenoise-service --test service releasing_a_live_guard
    Invoke-AudioCargo test @flags -p undenoise-service --test service diagnostics_follow
    if ($Model) {
        $env:UN_DENOISE_TEST_MODEL = (Resolve-Path -LiteralPath $Model).Path
        Invoke-AudioCargo test @flags -p undenoise-service --lib pauses_preserve '--' --ignored
    } else { Write-Output 'SKIP model comparison (supply -Model)' }
    if ($Wet) {
        $env:UN_DENOISE_TEST_WET = (Resolve-Path -LiteralPath $Wet).Path
        Invoke-AudioCargo test @flags -p undenoise-host --lib mute_rendered_plugin '--' --ignored --nocapture
    } else { Write-Output 'SKIP external waveform (supply -Wet)' }
} finally {
    $env:UN_DENOISE_TEST_MODEL = $oldModel
    $env:UN_DENOISE_TEST_WET = $oldWet
    Pop-Location
}
