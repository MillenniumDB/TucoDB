$ErrorActionPreference = 'Stop'

function Emit-Json {
    param([hashtable]$Payload)
    if ($Payload.Count -eq 0) {
        [Console]::Out.WriteLine('{}')
    } else {
        $json = $Payload | ConvertTo-Json -Compress -Depth 4
        [Console]::Out.WriteLine($json)
    }
}

function Get-Sha256Hex {
    param([string]$Text)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($Text)
        $hash = $sha.ComputeHash($bytes)
        return ([System.BitConverter]::ToString($hash)).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

try {
    $rawInput = [Console]::In.ReadToEnd()
    $hookInput = $null
    if (-not [string]::IsNullOrWhiteSpace($rawInput)) {
        $hookInput = $rawInput | ConvertFrom-Json
    }

    # Only run on normal turn completion (avoid intercepting cancellations, errors, or budget limits).
    if ($null -ne $hookInput -and $hookInput.PSObject.Properties['terminationReason']) {
        $reason = [string]$hookInput.terminationReason
        if ($reason -ne '' -and $reason -ne 'NO_TOOL_CALL') {
            Emit-Json @{}
            exit 0
        }
    }

    # Prevent infinite continuation loops (allow up to 2 automatic retry cycles per turn).
    $executionNum = 0
    if ($null -ne $hookInput -and $hookInput.PSObject.Properties['executionNum']) {
        $executionNum = [int]$hookInput.executionNum
    }
    $continuationActive = $false
    if ($null -ne $hookInput -and $hookInput.PSObject.Properties['continuationActive']) {
        $continuationActive = [bool]$hookInput.continuationActive
    }

    # Claude Code (.claude/settings.json) names these fields differently and continues on 'block'.
    $continueDecision = 'continue'
    if ($null -ne $hookInput -and $hookInput.PSObject.Properties['hook_event_name']) {
        $continueDecision = 'block'
        if ($hookInput.PSObject.Properties['stop_hook_active']) {
            $continuationActive = [bool]$hookInput.stop_hook_active
        }
    }
    if ($executionNum -ge 3) {
        Emit-Json @{}
        exit 0
    }

    $repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
    Push-Location $repoRoot
    try {
        # Use Continue so stderr from git/cargo with 2>&1 does not throw in Windows PowerShell 5.1.
        $ErrorActionPreference = 'Continue'
        $srcStatusLines = @(& git status --porcelain -- src 2>$null)
        if ($LASTEXITCODE -ne 0 -or $srcStatusLines.Count -eq 0) {
            Emit-Json @{}
            exit 0
        }

        # Build a deterministic fingerprint of all tracked + untracked changes under src/.
        $sb = New-Object System.Text.StringBuilder
        $null = $sb.AppendLine(($srcStatusLines -join "`n"))

        $diffLines = @(& git diff HEAD -- src 2>$null)
        if ($diffLines.Count -gt 0) {
            $null = $sb.AppendLine(($diffLines -join "`n"))
        }

        foreach ($line in $srcStatusLines) {
            if ($line.StartsWith('?? ')) {
                $relPath = $line.Substring(3).Trim().Trim('"')
                $fullPath = Join-Path $repoRoot $relPath
                if (Test-Path -LiteralPath $fullPath -PathType Leaf) {
                    $null = $sb.AppendLine("--- UNTRACKED: $relPath ---")
                    $null = $sb.AppendLine([System.IO.File]::ReadAllText($fullPath))
                }
            }
        }

        $fingerprint = Get-Sha256Hex -Text $sb.ToString()
        $targetDir = Join-Path $repoRoot 'target'
        $passedFile = Join-Path $targetDir '.ai-last-passed-src.sha256'
        $failedFile = Join-Path $targetDir '.ai-last-failed-src.sha256'

        # Skip if this exact src/ state already passed integration tests.
        if (Test-Path -LiteralPath $passedFile) {
            $lastPassed = (Get-Content -LiteralPath $passedFile -Raw).Trim()
            if ($lastPassed -eq $fingerprint) {
                Emit-Json @{}
                exit 0
            }
        }

        # If we already asked the agent to continue and src/ did not change, do not loop.
        if ($continuationActive -and (Test-Path -LiteralPath $failedFile)) {
            $lastFailed = (Get-Content -LiteralPath $failedFile -Raw).Trim()
            if ($lastFailed -eq $fingerprint) {
                Emit-Json @{}
                exit 0
            }
        }

        $runner = Join-Path $repoRoot 'scripts\run-tests.cmd'
        $rawOutput = @(& $runner --no-color --failures-only 2>&1)
        $exitCode = $LASTEXITCODE

        if (-not (Test-Path -LiteralPath $targetDir)) {
            $null = New-Item -ItemType Directory -Path $targetDir -Force
        }

        if ($exitCode -eq 0) {
            [System.IO.File]::WriteAllText($passedFile, $fingerprint)
            if (Test-Path -LiteralPath $failedFile) {
                Remove-Item -LiteralPath $failedFile -Force -ErrorAction SilentlyContinue
            }
            Emit-Json @{}
            exit 0
        }

        [System.IO.File]::WriteAllText($failedFile, $fingerprint)

        $textOutput = ($rawOutput | ForEach-Object { $_.ToString() }) -join "`n"
        $maxChars = 4000
        if ($textOutput.Length -gt $maxChars) {
            $textOutput = $textOutput.Substring(0, $maxChars) + "`n... (output truncated)"
        }

        $msg = "Integration tests failed after changes in src/ (exit code $exitCode). Please fix the failures before finishing:`n`n$textOutput"
        Emit-Json @{
            decision = $continueDecision
            reason   = $msg
        }
        exit 0
    } finally {
        Pop-Location
    }
} catch {
    # Never break the agent session if the hook itself hits an unexpected environment error.
    Emit-Json @{}
    exit 0
}
