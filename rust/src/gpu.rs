use anyhow::{Result, ensure};
pub const QUERY: &str = "env LC_ALL=C nvidia-smi --query-gpu=index,name,uuid,utilization.gpu,memory.used,memory.total,memory.free,temperature.gpu,compute_mode --format=csv,noheader,nounits";
#[derive(Clone, Debug)]
pub struct Gpu {
    pub index: u32,
    pub name: String,
    pub uuid: String,
    pub utilization: Option<f64>,
    pub used: Option<f64>,
    pub total: Option<f64>,
    pub free: Option<f64>,
    pub temperature: Option<f64>,
    pub mode: String,
}
impl Gpu {
    pub fn load_hint(&self) -> &'static str {
        match self.mode.as_str() {
            "Prohibited" => "Compute prohibited",
            "Exclusive_Process" | "Exclusive_Thread" | "Exclusive Process" | "Exclusive Thread" => {
                "Exclusive mode — check ownership"
            }
            "Default" => match (self.utilization, self.free, self.total) {
                (Some(u), Some(f), Some(t)) if t > 0. && u < 10. && f / t >= 0.8 => "Low load",
                (Some(_), Some(_), Some(_)) => "In use",
                _ => "Unknown load",
            },
            _ => "Unknown compute mode",
        }
    }
    pub fn summary(&self) -> String {
        format!(
            "{} · {}% · {}/{} MiB free",
            self.name,
            number(self.utilization),
            number(self.free),
            number(self.total)
        )
    }
    pub fn details(&self) -> String {
        format!(
            "GPU {} · {}\n{}\nUtilization: {}%\nVRAM: {} / {} MiB used · {} MiB free\nTemperature: {} °C\nCompute mode: {}\n{}",
            self.index,
            self.name,
            self.uuid,
            number(self.utilization),
            number(self.used),
            number(self.total),
            number(self.free),
            number(self.temperature),
            self.mode,
            self.load_hint()
        )
    }
}
pub fn number(n: Option<f64>) -> String {
    n.map(|v| format!("{v:.0}")).unwrap_or_else(|| "?".into())
}
pub fn parse(input: &str) -> Result<Vec<Gpu>> {
    ensure!(input.len() <= 131072, "GPU response is too large");
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    let number = |s: &str| {
        s.trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.)
    };
    for row in csv::ReaderBuilder::new()
        .has_headers(false)
        .trim(csv::Trim::All)
        .from_reader(input.as_bytes())
        .records()
    {
        let r = row?;
        ensure!(r.len() == 9, "Unexpected nvidia-smi output");
        let index = r[0].parse()?;
        ensure!(
            seen.insert(index) && !r[1].is_empty(),
            "Invalid GPU index or name"
        );
        let total = number(&r[5]);
        let bounded = |s: &str| number(s).filter(|n| total.is_none_or(|t| *n <= t));
        out.push(Gpu {
            index,
            name: r[1].into(),
            uuid: r[2].into(),
            utilization: number(&r[3]).filter(|n| *n <= 100.),
            used: bounded(&r[4]),
            total,
            free: bounded(&r[6]),
            temperature: number(&r[7]),
            mode: r[8].into(),
        });
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_measurements_and_does_not_promise_access() -> Result<()> {
        let g = parse("0, RTX 4090, GPU-a, 0, 100, 24000, 23900, 30, Default\n")?;
        assert_eq!(g[0].load_hint(), "Low load");
        let g = parse("0, GPU, a, 101, 10000, 100, nan, N/A, Prohibited")?;
        assert_eq!(g[0].utilization, None);
        assert_eq!(g[0].used, None);
        assert_eq!(g[0].load_hint(), "Compute prohibited");
        Ok(())
    }
    #[test]
    fn rejects_duplicate_index_and_malformed_csv() {
        assert!(parse("0,a,b,1,1,2,1,30,Default\n0,a,b,1,1,2,1,30,Default").is_err());
        assert!(parse("not a gpu").is_err());
    }
}
