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
