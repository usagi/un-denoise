# Invoked by the desktop worker in a new private directory after confirmation.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (Get-PnpDevice -Class MEDIA | Where-Object { $_.FriendlyName -eq 'VB-Audio Virtual Cable' -or $_.InstanceId -like '*VBAUDIOVAC*' }) { exit 21 }
$zip = Join-Path $PWD 'cable.zip'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Invoke-WebRequest -UseBasicParsing -Uri 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip' -OutFile $zip -TimeoutSec 120
if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne 'BC44E8974191A5A2427D6C979E2DAB08DBB09925F3F435DFA2F0BA3E45B6EB90') { exit 22 }
Expand-Archive -LiteralPath $zip -DestinationPath 'driver'
$exe = Join-Path $PWD 'driver\VBCABLE_Setup_x64.exe'
if ((Get-AuthenticodeSignature -LiteralPath $exe).Status -ne 'Valid') { exit 23 }
try {
    $p = Start-Process -FilePath $exe -WorkingDirectory (Split-Path $exe) -ArgumentList '-i','-h' -Verb RunAs -Wait -PassThru
} catch { exit 24 }
if ($p.ExitCode -ne 0) { exit 25 }
exit 0
