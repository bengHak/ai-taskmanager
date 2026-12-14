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
