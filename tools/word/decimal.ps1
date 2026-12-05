# Has a Word instance of its own lay out a document and export it as XPS,
# whose glyph runs give where each character stands, and reports, as
# JSON, Word's decimal symbol and each table cell's text with its row and
# column. decimal.sh reads the positions from the XPS file. Word's own
# Range.Information gives the start of the line for text aligned right,
# not where the text stands, so it is not used. Saves nothing but the XPS
# file, in the directory decimal.sh gives and removes.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File decimal.ps1 -Out report.json -PidFile word.pid -Xps out.xps -File file.docx
#
# Safety: the script starts its Word through Word.psm1, which learns the
# process id of that instance from the instance itself and refuses one that
# was already running. It changes no option, opens only the file it is
# given, read-only, and saves nothing.
param(
  [Parameter(Mandatory)][string]$Out,
  [string]$PidFile,
  [Parameter(Mandatory)][string]$Xps,
  [Parameter(Mandatory)][string]$File
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'Word.psm1') -Force

$session = Start-OwnWord -PidFile $PidFile
$word = $session.Word
$r = [ordered]@{ file = [IO.Path]::GetFileName($File); opened = $false; error = $null }
try {
  $word.Visible = $false
  $word.DisplayAlerts = 0
  $r.word_version = $word.Version + ' build ' + $word.Build
  # Word's decimal symbol, from the Windows region settings.
  $r.decimal_separator = $word.International('wdDecimalSeparator')
  $doc = $word.Documents.Open((Resolve-Path $File).Path, $false, $true, $false)
  try {
    $r.opened = $true
    $r.tables = @()
    foreach ($t in $doc.Tables) {
      $cells = @()
      foreach ($c in $t.Range.Cells) {
        $text = $c.Range.Paragraphs.Item(1).Range.Text -replace "[\r\a]+$", ''
        $cells += [ordered]@{ row = $c.RowIndex; column = $c.ColumnIndex; text = $text; alignment = [int]$c.Range.Paragraphs.Item(1).Alignment }
      }
      $r.tables += ,@($cells)
    }
    # OutputFileName, ExportFormat (wdExportFormatXPS = 18),
    # OpenAfterExport, OptimizeFor (print), Range (all), From, To, Item
    # (content), IncludeDocProps.
    $doc.ExportAsFixedFormat($Xps, 18, $false, 0, 0, 1, 1, 0, $false)
  } finally { $doc.Close([ref]0) }
} catch {
  $r.error = $_.Exception.Message
} finally {
  Stop-OwnWord $session
}
$r | ConvertTo-Json -Depth 30 | Out-File -Encoding utf8 $Out
