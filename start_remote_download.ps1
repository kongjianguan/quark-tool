$p = Start-Process -FilePath "C:/Users/he/AppData/Local/Programs/Python/Python313/python.exe" `
  -ArgumentList @(
    "-u",
    "C:/Users/he/remote_direct_downloader.py",
    "C:/Users/he/fc249_first_season_full_job.json",
    "D:/User/he/Downloads"
  ) `
  -RedirectStandardOutput "C:/Users/he/quark_fc249_stdout_20260827.log" `
  -RedirectStandardError "C:/Users/he/quark_fc249_stderr_20260827.log" `
  -WorkingDirectory "C:/Users/he" `
  -WindowStyle Hidden `
  -PassThru
Write-Output ("pid=" + $p.Id)
