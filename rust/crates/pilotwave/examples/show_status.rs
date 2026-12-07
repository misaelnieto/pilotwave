use pilotwave::cli::print_status_table;
use pilotwave::db::models::QueueStatus;

fn main() {
    print_status_table(&QueueStatus {
        ready: 1,
        running: 0,
        done: 42,
    });
}
