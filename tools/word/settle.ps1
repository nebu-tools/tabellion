# Opens a document with tracked changes in a Word instance of its own and
# reports, as JSON, what Word shows as opened and after each way of
# settling the changes: accept all, reject all, and accept or reject the
# changes of one author at a time. Saves nothing.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File settle.ps1 -Out report.json -PidFile word.pid -File file.docx
#
# Each state holds the paragraphs of the body with their text and whether
# they stand in a table, the tables with the text of their cells, and the
# revisions with their kind (Word's WdRevisionType), author and text.
# Each state starts from the file as opened: the document is closed
# without saving and opened again.
#
# Safety: the script starts its Word through Word.psm1, which learns the
# process id of that instance from the instance itself and refuses one that
# was already running. It changes no option, opens only the file it is
# given, and saves nothing.
param(
  [Parameter(Mandatory)][string]$Out,
  [string]$PidFile,
  [Parameter(Mandatory)][string]$File
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'Word.psm1') -Force

function Text-Of($range) {
  $range.TextRetrievalMode.IncludeFieldCodes = $false
  $range.TextRetrievalMode.IncludeHiddenText = $false
  $range.Text
}

function Reading($doc) {
  $s = [ordered]@{ paragraphs = @(); tables = @(); revisions = @() }
  foreach ($p in $doc.Paragraphs) {
    $s.paragraphs += [ordered]@{ text = (Text-Of $p.Range); in_table = [bool]$p.Range.Information(12) }
  }
  foreach ($t in $doc.Tables) {
    $cells = @()
    foreach ($c in $t.Range.Cells) {
      $cells += [ordered]@{ row = $c.RowIndex; column = $c.ColumnIndex; text = ((Text-Of $c.Range) -replace "[\r\a]+$", '') }
    }
    $s.tables += ,@($cells)
  }
  foreach ($rev in $doc.Revisions) {
    $s.revisions += [ordered]@{ type = [int]$rev.Type; author = $rev.Author; text = $rev.Range.Text }
  }
  $s
}

# Settles the revisions of one author, or all of them, from the last to
# the first, as Word's "Accept All Changes by" does through its filter.
function Settle($doc, [bool]$accept, [string]$author) {
  if (-not $author) {
    if ($accept) { $doc.Revisions.AcceptAll() } else { $doc.Revisions.RejectAll() }
    return
  }
  for ($i = $doc.Revisions.Count; $i -ge 1; $i--) {
    if ($i -gt $doc.Revisions.Count) { continue }
    $rev = $doc.Revisions.Item($i)
    if ($rev.Author -ne $author) { continue }
    if ($accept) { $rev.Accept() } else { $rev.Reject() }
  }
}

$session = Start-OwnWord -PidFile $PidFile
$word = $session.Word
$r = [ordered]@{ file = [IO.Path]::GetFileName($File); opened = $false; error = $null }
try {
  $word.Visible = $false
  $word.DisplayAlerts = 0
  $r.word_version = $word.Version + ' build ' + $word.Build
  $path = (Resolve-Path $File).Path
  # FileName, ConfirmConversions, ReadOnly, AddToRecentFiles.
  $doc = $word.Documents.Open($path, $false, $true, $false)
  $authors = @()
  try {
    $r.opened = $true
    $r.as_opened = Reading $doc
    foreach ($rev in $doc.Revisions) { if ($authors -notcontains $rev.Author) { $authors += $rev.Author } }
  } finally { $doc.Close([ref]0) }
  $r.settled = @()
  $ways = @(@{ accept = $true; author = '' }, @{ accept = $false; author = '' })
  foreach ($a in ($authors | Sort-Object)) {
    $ways += @{ accept = $true; author = $a }
    $ways += @{ accept = $false; author = $a }
  }
  foreach ($w in $ways) {
    $doc = $word.Documents.Open($path, $false, $true, $false)
    try {
      $doc.TrackRevisions = $false
      Settle $doc $w.accept $w.author
      $state = Reading $doc
      $r.settled += [ordered]@{ accept = $w.accept; author = $(if ($w.author) { $w.author } else { $null }); reading = $state }
    } finally { $doc.Close([ref]0) }
  }
} catch {
  $r.error = $_.Exception.Message
} finally {
  Stop-OwnWord $session
}
$r | ConvertTo-Json -Depth 30 | Out-File -Encoding utf8 $Out
