# usage: playtest.ps1 file1.mp4 file2.mp4 ... (names under $env:USERPROFILE\.rift-scale\out); prints the RESULT lines
$root="$env:USERPROFILE\.rift-scale"; $u=$root -replace '\\','/'; $edge='C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
foreach($n in $args){
  $prof="$root\edgeprof"; $log="$root\edge-$n.log"; Remove-Item $log -ErrorAction SilentlyContinue
  $url="file:///$u/out/play.html?f=file:///$u/out/$n"
  $p=Start-Process -FilePath $edge -ArgumentList "--user-data-dir=$prof","--no-first-run","--no-default-browser-check","--autoplay-policy=no-user-gesture-required","--allow-file-access-from-files","--enable-logging=stderr","--v=0","--window-size=1000,600","--new-window","--disable-features=BackgroundVideoPauseOptimization,CalculateNativeWinOcclusion","--disable-renderer-backgrounding","--disable-backgrounding-occluded-windows",$url -RedirectStandardError $log -PassThru -WindowStyle Normal
  $t0=Get-Date
  while(((Get-Date)-$t0).TotalSeconds -lt 45){ Start-Sleep -Milliseconds 500; if((Test-Path $log) -and (Select-String -Path $log -Pattern 'RESULT ' -Quiet)){break} }
  Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" | Where-Object { $_.CommandLine -like "*edgeprof*" } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Milliseconds 800
  Write-Output "== $n"
  Select-String -Path $log -Pattern 'RESULT ' | ForEach-Object { $_.Line -replace '^.*RESULT','RESULT' -replace '", source:.*$','' } | Select-Object -Last 14
}
Remove-Item -Recurse -Force $prof -ErrorAction SilentlyContinue
