fn main() {
    lbf_build::Resources {
        product: "LBF Admin",
        description: "LBF Admin — event logs, services and scheduled tasks",
        icon: Some("res/app.ico"),
        manifest: true,
    }
    .compile();
}
