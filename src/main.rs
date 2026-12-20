//! `sentinel`: a thin command line over the library (see `sentinel::cli`).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match sentinel::cli(&args) {
        Ok(out) => print!("{}", out),
        Err(message) => {
            eprintln!("error: {}", message);
            std::process::exit(1);
        }
    }
}
