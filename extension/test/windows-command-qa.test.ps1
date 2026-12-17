$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-command-qa.ps1')

$expected = @('git status', 'npm run')
$ids = @('tc-command-git status', 'tc-command-npm run')

function New-CachedRow($Id, $Y) {
    [pscustomobject]@{
        Cached = [pscustomobject]@{
            AutomationId = $Id
            BoundingRectangle = [pscustomobject]@{ IsEmpty = $false; Y = $Y }
        }
    }
}

$row = New-CachedRow $null 10
$script:idReads = 0
$script:yReads = 0
$row.Cached | Add-Member -Force -MemberType ScriptProperty -Name AutomationId -Value {
    $script:idReads++
    if ($script:idReads -eq 1) { 'tc-command-git status' }
}
$row.Cached.BoundingRectangle | Add-Member -Force -MemberType ScriptProperty -Name Y -Value {
    $script:yReads++
    if ($script:yReads -eq 1) { 10 }
}
$npm = New-CachedRow 'tc-command-npm run' 20
$result = Read-CommandOrderSample -Elements @($npm, $row) -CommandIds $ids
if ($script:idReads -ne 1 -or $script:yReads -ne 1 -or ($result.Rows -join '|') -cne 'git status|npm run') {
    throw 'Command row IDs and Y coordinates must be read once and ordered by their captured position.'
}

$git = New-CachedRow 'tc-command-git status' 10
$missingId = New-CachedRow $null 10
$correct = @($git, $npm)
$script:captures = 0
Wait-CommandOrder -Expected $expected -PollMilliseconds 0 -ReadSample {
    $script:captures++
    $rows = switch ($script:captures) {
        1 { $missingId; $npm }
        2 { $npm }
        4 { $missingId; $npm }
        default { $correct }
    }
    Read-CommandOrderSample -Elements @($rows) -CommandIds $ids
}
if ($script:captures -ne 6) { throw 'An invalid or incomplete sample must reset the consecutive-match check.' }

function Assert-OrderFailure([scriptblock]$ReadSample, [string]$Message) {
    $caught = $null
    try {
        Wait-CommandOrder -Expected $expected -ReadSample $ReadSample -TimeoutMilliseconds 0
    } catch {
        $caught = $_.Exception.Message
    }
    if (!$caught -or !$caught.Contains($Message)) {
        throw "Expected a failure containing '$Message'. Got '$caught'."
    }
}

Assert-OrderFailure {
    $outOfOrder = New-CachedRow 'tc-command-git status' 30
    Read-CommandOrderSample -Elements @($outOfOrder, $npm) -CommandIds $ids
} 'Last complete order [npm run, git status]'
Assert-OrderFailure { Read-CommandOrderSample -Elements @($missingId, $npm) -CommandIds $ids } 'lost its automation ID'
Assert-OrderFailure { throw [InvalidOperationException]::new('UI Automation returned a permanent error') } `
    'UI Automation returned a permanent error'

Write-Output 'Passed Windows Command snapshot checks for single reads, ID loss, incomplete snapshots, recovery, wrong order, and permanent errors.'

function New-LogSample([int[]]$Indices) {
    $elements = foreach ($index in $Indices) {
        [pscustomobject]@{ Cached = [pscustomobject]@{
            AutomationId = "tc-log-row-$index"; Name = "target $index"; HasKeyboardFocus = $false
        } }
    }
    Read-LogViewport $elements
}

$viewport = New-LogSample @(100, 98, 99)
if ($viewport.First -ne 98 -or $viewport.Last -ne 100 -or $viewport.Labels[99] -cne 'target 99') {
    throw 'Incorrect virtual row IDs or cached labels.'
}
if (!(New-LogSample @(98, 100)).Problem -or !(New-LogSample @(99, 99)).Problem) {
    throw 'Gaps and duplicate rows must not be accepted as a complete viewport.'
}

# A stale frame, an incomplete refresh and an outstanding fetch must not
# each trigger another movement while the original input is in flight.
$script:sampleIndex = 0
$script:keys = @()
Move-LogViewport -Through 100 -PollMilliseconds 0 -SendKey { param($key) $script:keys += $key } -ReadSample {
    switch (++$script:sampleIndex) {
        1 { New-LogSample (68..86) }
        2 { New-LogSample (68..86) }
        3 { New-LogSample @(84, 86) }
        4 { New-LogSample (84..99) }
        5 { New-LogSample (85..99) }
        default { New-LogSample (85..103) }
    }
}
if (($script:keys -join ',') -ne '34,40') { throw "Unexpected log navigation keys $script:keys." }

$caught = $null
try {
    Move-LogViewport -Through 201 -TimeoutMilliseconds 0 -PollMilliseconds 0 -SendKey {} -ReadSample {
        New-LogSample (177..194)
    }
} catch { $caught = $_.Exception.Message }
if (!$caught -or !$caught.Contains('201. Sent 1 ') -or !$caught.Contains('mounted 177..194')) {
    throw "Stalled navigation did not report the target, key count and last mounted range. Got '$caught'."
}
Write-Output 'Passed virtual log cache, page advancement, in-flight input and bounded stall diagnostics.'
