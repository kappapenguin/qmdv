# Generate fixtures/large_code.rs for code-view / highlighting performance checks.
#
# This script is ASCII-only so Windows PowerShell 5.1 can parse it regardless
# of the active code page. The generated file is kept below 100 KB so it can be
# committed; the 20k+ line pathological case is generated in memory by the
# qmdv-render tests.
$ErrorActionPreference = "Stop"
$out = Join-Path $PSScriptRoot "large_code.rs"

$header = @'
//! Auto-generated large Rust file for qmdv performance checks.
//! Regenerate with fixtures/generate_large_code.ps1.
#![allow(dead_code)]

'@

$section = @'
/// Section {N}: a small module with realistic token variety.
pub mod section_{N} {
    use std::collections::HashMap;

    /// Values and their labels.
    #[derive(Debug, Clone, Default)]
    pub struct Data{N} {
        pub values: Vec<i64>,
        pub labels: HashMap<String, usize>,
    }

    impl Data{N} {
        pub fn new() -> Self {
            Self { values: Vec::new(), labels: HashMap::new() }
        }

        pub fn push(&mut self, label: &str, value: i64) {
            self.labels.insert(label.to_owned(), self.values.len());
            self.values.push(value);
        }

        pub fn sum(&self) -> i64 {
            self.values.iter().copied().sum::<i64>()
        }
    }

    pub fn run_{N}() -> i64 {
        let mut data = Data{N}::new();
        for step in 0..32 {
            let label = format!("step-{step}");
            data.push(&label, i64::from(step) * {N});
        }
        data.sum()
    }
}

'@

$builder = [System.Text.StringBuilder]::new()
[void]$builder.Append($header)
for ($i = 0; $i -lt 40; $i++) {
    [void]$builder.Append($section.Replace('{N}', [string]$i))
}

[void]$builder.AppendLine("fn main() {")
[void]$builder.AppendLine("    let total: i64 = section_0::run_0();")
[void]$builder.AppendLine("    println!(`"total = {total}`");")
[void]$builder.AppendLine("}")
Set-Content -Path $out -Value $builder.ToString() -NoNewline -Encoding utf8
Write-Host "wrote $out ($((Get-Item $out).Length) bytes)"
