//! Документы, с которыми Nimi открывается в первый раз.

use rune::TextEdit;
use shelf::Doc;

use crate::text::Text;

const BRIEF: &str = r##"<h1>Neighborhood Library Night</h1>
<p>One evening a month, the branch on Alder Street stays open until eleven. <b>No program, no tickets</b>, just warm lights, long tables and people reading next to each other.</p>
<p></p><h2>Why now</h2>
<p>Visits after 6 PM grew by a third this year, and most of those visitors stay for more than an hour. They ask for the same three things:</p>
<ul><li>Quiet that lasts past closing time</li><li>A place to sit that isn’t a café</li><li>Someone to recommend the <i>next</i> book</li></ul>
<p></p><h2>What we need</h2>
<ol><li>Two staff members until 11:30 PM</li><li>Tea, cups and a <u>strict</u> no-laptop table</li><li>A sign that reads well from across the street</li></ol>
<p></p><blockquote>“I came for the heating and left with four novels.”</blockquote>
<p></p><h2>First date</h2>
<p>Thursday, <span style="color:#2563c9">January 21</span>. We decide in March whether to keep going.</p>"##;

const LISBON: &str = r##"<h1>Lisbon in April</h1>
<p>Four days, one carry-on each. The numbers live in the spreadsheet; this page is for everything else.</p>
<p></p><h2>Saturday</h2>
<p>Land at noon, drop the bags, walk up to <b>Alfama</b> before the light goes.</p>
<p></p><h2>Monday</h2>
<p>Train to Sintra from Rossio. Go early: the palace fills up by ten.</p>
<ul><li>Good shoes</li><li>Water</li><li>Cash for the 434 bus</li></ul>"##;

const LETTER: &str = r##"<p>Dear Ms. Novak,</p><p></p>
<p>Thank you for sending the plumber so quickly. The kitchen tap is fixed, but the radiator in the small bedroom still stays cold, even with the valve fully open.</p><p></p>
<p>Could someone take a look this week? I am home every day after 5 PM.</p><p></p>
<p>Best regards,<br>Alex</p>"##;

const NOTES: &str = r##"<h1>Reading Notes</h1><p></p>
<h3>The Timeless Way of Building</h3>
<p>Buildings are alive when the <i>patterns of events</i> in them are alive.</p>
<blockquote>Start with what people already do, then give it a shape.</blockquote>
<p></p><h3>Still to read</h3>
<ul><li>A Pattern Language</li><li>How Buildings Learn</li></ul>"##;

/// Абзацы примеров разделены пустыми строками там, где их поставил бы человек.
pub fn all(now: i64) -> Vec<Doc<Text>> {
    const DAY: i64 = 86_400_000;
    let doc = |id: &str, title: &str, days: i64, html: &str| {
        let mut edit = TextEdit::from_html_with_color(html);
        edit.set_caret(0);
        edit.clear_history();
        Doc::new(id, title, now - days * DAY, Text::new(edit))
    };
    vec![
        doc("library-night", "Library Night", 0, BRIEF),
        doc("lisbon-in-april", "Lisbon in April", 1, LISBON),
        doc("letter-to-the-landlord", "Letter to the Landlord", 4, LETTER),
        doc("reading-notes", "Reading Notes", 13, NOTES),
    ]
}
