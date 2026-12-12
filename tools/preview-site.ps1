# Serve only the static website on the local machine.
param([int]$Port = 5173)
$site = (Resolve-Path (Join-Path $PSScriptRoot '..\site')).Path
$python = (Get-Command python.exe -ErrorAction Stop).Source
$log = Join-Path $env:TEMP "discodex-website-$Port"
$server = Start-Process -FilePath $python -ArgumentList @('-m','http.server',"$Port",'--bind','127.0.0.1') -WorkingDirectory $site -WindowStyle Hidden -RedirectStandardOutput "$log.out.log" -RedirectStandardError "$log.err.log" -PassThru
Start-Sleep -Milliseconds 900
if ($server.HasExited) { throw "Could not start the website on port $Port. See $log.err.log" }
Write-Output "Discodex is running at http://127.0.0.1:$Port/ (PID $($server.Id))"
