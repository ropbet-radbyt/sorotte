use std::io::BufRead;

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn local_input_lines(input: impl BufRead) -> impl Iterator<Item = String> {
    input
        .lines()
        .map_while(Result::ok)
        .enumerate()
        .map(|(index, mut line)| {
            if index == 0 && line.starts_with('\u{feff}') {
                line.remove(0);
            }
            line
        })
}

pub(super) fn spawn_local_input_receiver() -> UnboundedReceiver<String> {
    let (sender, receiver) = unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in local_input_lines(stdin.lock()) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });

    receiver
}

#[test]
fn first_piped_command_accepts_a_utf8_signature_without_trimming_later_input() {
    use sorotte_client_app::app_boundary::commands::{
        LocalInputCommand, parse_local_input_command,
    };

    let script = "\u{feff}list\r\n  hello 世界\r\n\u{feff}later\n";
    let mut lines = local_input_lines(script.as_bytes());
    assert_eq!(
        parse_local_input_command(&lines.next().unwrap()),
        Some(LocalInputCommand::RequestUserList)
    );
    assert_eq!(lines.collect::<Vec<_>>(), ["  hello 世界", "\u{feff}later"]);
    assert_eq!(
        local_input_lines(" list\n".as_bytes()).next().unwrap(),
        " list"
    );
}

pub(super) async fn recv_local_input_line(
    local_input_rx: &mut Option<&mut UnboundedReceiver<String>>,
) -> Option<String> {
    match local_input_rx {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending::<Option<String>>().await,
    }
}
