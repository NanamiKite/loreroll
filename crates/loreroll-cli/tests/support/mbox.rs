//! A thread in the mbox form an archive serves it in, for the tests to open.

/// A patch and a reply that says `comment` under `return ret;`.
pub fn thread(comment: &str) -> Vec<u8> {
    const SEPARATOR: &str = "From mboxrd@z Thu Jan  1 00:00:00 1970\n";
    let patch = concat!(
        "From: Dev <dev@example.org>\n",
        "Subject: [PATCH] frobnicator: check the return value\n",
        "Date: Thu, 01 Jan 1970 00:02:03 +0000\n",
        "Message-ID: <p1@example.org>\n",
        "\n",
        "Check what frob_enable() returns.\n",
        "---\n",
        " a.c | 4 +++-\n",
        "diff --git a/a.c b/a.c\n",
        "--- a/a.c\n",
        "+++ b/a.c\n",
        "@@ -1,2 +1,5 @@\n",
        "+\tint ret = frob_enable(f);\n",
        "+\tif (ret)\n",
        "+\t\treturn ret;\n",
        " \treturn 0;\n",
        " }\n",
    );
    let reply = concat!(
        "From: Rev <rev@example.org>\n",
        "Subject: Re: [PATCH] frobnicator: check the return value\n",
        "Date: Thu, 01 Jan 1970 00:03:00 +0000\n",
        "Message-ID: <r1@example.org>\n",
        "In-Reply-To: <p1@example.org>\n",
        "\n",
        "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:\n",
        "> +\tif (ret)\n",
        "> +\t\treturn ret;\n",
    );
    let reply = format!("{reply}{comment}\n");
    format!("{SEPARATOR}{patch}\n{SEPARATOR}{reply}\n").into_bytes()
}

/// A patch and ONE reply carrying two separate inline comments under the same Message-ID.
#[allow(dead_code)]
pub fn multi_comment_thread(first: &str, second: &str) -> Vec<u8> {
    const SEPARATOR: &str = "From mboxrd@z Thu Jan  1 00:00:00 1970\n";
    let patch = concat!(
        "From: Dev <dev@example.org>\n",
        "Subject: [PATCH] frobnicator: check the return value\n",
        "Date: Thu, 01 Jan 1970 00:02:03 +0000\n",
        "Message-ID: <p1@example.org>\n",
        "\n",
        "Check what frob_enable() returns.\n",
        "---\n",
        " a.c | 4 +++-\n",
        "diff --git a/a.c b/a.c\n",
        "--- a/a.c\n",
        "+++ b/a.c\n",
        "@@ -1,2 +1,5 @@\n",
        "+\tint ret = frob_enable(f);\n",
        "+\tif (ret)\n",
        "+\t\treturn ret;\n",
        " \treturn 0;\n",
        " }\n",
    );
    let reply = format!(
        concat!(
            "From: Rev <rev@example.org>\n",
            "Subject: Re: [PATCH] frobnicator: check the return value\n",
            "Date: Thu, 01 Jan 1970 00:03:00 +0000\n",
            "Message-ID: <r1@example.org>\n",
            "In-Reply-To: <p1@example.org>\n",
            "\n",
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:\n",
            "> +\tint ret = frob_enable(f);\n",
            "{}\n",
            "\n",
            "> +\t\treturn ret;\n",
            "{}\n",
        ),
        first, second
    );
    format!("{SEPARATOR}{patch}\n{SEPARATOR}{reply}\n").into_bytes()
}
