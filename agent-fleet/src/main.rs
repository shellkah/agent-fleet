use agent_fleet::config::Config;

fn main() {
    let cfg = Config::load();
    println!("config     {}", Config::path().display());
    println!("panel edge {:?}", cfg.panel.edge);
    println!("thresholds {:?}", cfg.thresholds());
}
