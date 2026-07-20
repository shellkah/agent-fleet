use agent_fleet::config::Config;

fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("dump-sessions") {
        return agent_fleet::dump::dump_sessions();
    }

    let cfg = Config::load();
    println!("config     {}", Config::path().display());
    println!("panel edge {:?}", cfg.panel.edge);
    println!("thresholds {:?}", cfg.thresholds());
    Ok(())
}
