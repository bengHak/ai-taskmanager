function Read-LogViewport([object[]]$Elements) {
    $focus = '<none>'
    $labels = @{}
    foreach ($element in $Elements) {
        $cached = $element.Cached
        $id = $cached.AutomationId
        if ($cached.HasKeyboardFocus) { $focus = $id }
        if ($id -cnotmatch '^tc-log-row-([0-9]+)$') { continue }
        $index = [int]$Matches[1]
        if ($labels.ContainsKey($index)) { return @{ Problem = "Duplicate $id" } }
        $labels[$index] = $cached.Name
    }
    if (!$labels.Count) { return @{ Problem = "No log rows mounted, focus '$focus'" } }
    $indices = @($labels.Keys | Sort-Object)
    $first = $indices[0]
    $last = $indices[-1]
    if ($last - $first + 1 -ne $indices.Count) { return @{ Problem = "Incomplete log range $first..$last" } }
    return @{ First = $first; Last = $last; Labels = $labels; Summary = "mounted $first..$last, focus '$focus'" }
}

function Move-LogViewport([int]$Through, [scriptblock]$ReadSample, [scriptblock]$SendKey,
                          [int]$TimeoutMilliseconds = 15000, [int]$PollMilliseconds = 60) {
    # One movement per observed advance. A pending fetch or stale UIA tree must
    # never cause another key to be posted. Leave two adjacent rows for checks.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $last = -1
    $summary = '<none>'
    $problem = '<none>'
    $sent = 0
    do {
        $sample = & $ReadSample
        if ($sample.Problem) {
            $problem = $sample.Problem
        } else {
            $summary = $sample.Summary
            if ($sample.First -gt $Through - 1 -or ($last -ge 0 -and $sample.First -gt $last + 1)) {
                throw "Skipped rows on the way to $Through after $last ($summary)."
            }
            if ($sample.Last -ge $Through) { return }
            if ($sample.Last -gt $last) {
                $last = $sample.Last
                # Near a page boundary, the mounted range can be truncated at
                # the end of the current fetch. Advance one row in that case.
                $key = if ($Through - $last -le 3) { 0x28 } else { 0x22 } # Down / Page Down
                & $SendKey $key
                $sent++
            }
        }
        if ($PollMilliseconds) { Start-Sleep -Milliseconds $PollMilliseconds }
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMilliseconds)
    throw "Log did not reach $Through. Sent $sent navigation events. Last viewport [$summary]. Last incomplete sample [$problem]."
}

function Read-CommandOrderSample([object[]]$Elements, [string[]]$CommandIds) {
    $seenIds = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $seenY = [System.Collections.Generic.HashSet[double]]::new()
    $rows = foreach ($element in $Elements) {
        $cached = $element.Cached
        $id = $cached.AutomationId
        if (!$id -or $CommandIds -cnotcontains $id) {
            return @{ Problem = "A command row lost its automation ID (observed '$id')." }
        }
        $bounds = $cached.BoundingRectangle
        $y = if ($null -ne $bounds -and !$bounds.IsEmpty) { $bounds.Y }
        if ($null -eq $y) {
            return @{ Problem = "Command row '$id' has no cached bounds." }
        }
        if ([double]::IsNaN($y) -or [double]::IsInfinity($y) -or !$seenY.Add($y)) {
            return @{ Problem = "Command row '$id' has an invalid or shared Y coordinate ($y)." }
        }
        if (!$seenIds.Add($id)) {
            return @{ Problem = "Command row '$id' appeared more than once." }
        }
        [pscustomobject]@{ Name = $id.Substring('tc-command-'.Length); Y = $y }
    }
    return @{ Rows = @($rows | Sort-Object Y | ForEach-Object { $_.Name }) }
}

function Wait-CommandOrder([string[]]$Expected, [scriptblock]$ReadSample,
                           [int]$TimeoutMilliseconds = 15000, [int]$PollMilliseconds = 150) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $matched = $false
    $lastComplete = '<none>'
    $lastProblem = '<none>'
    do {
        $sample = & $ReadSample
        if ($sample.Problem) {
            $lastProblem = $sample.Problem
            $matched = $false
        } else {
            $lastComplete = $sample.Rows -join ', '
            $sameOrder = ($sample.Rows -join '|') -ceq ($Expected -join '|')
            if ($sameOrder -and $matched -and $timer.ElapsedMilliseconds -lt $TimeoutMilliseconds) { return }
            $matched = $sameOrder
        }
        $remaining = $TimeoutMilliseconds - $timer.ElapsedMilliseconds
        if ($remaining -gt 0) { Start-Sleep -Milliseconds ([Math]::Min($remaining, $PollMilliseconds)) }
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMilliseconds)
    throw "Expected command rows [$($Expected -join ', ')]. Last complete order [$lastComplete]. Last incomplete sample [$lastProblem]."
}
