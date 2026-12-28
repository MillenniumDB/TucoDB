// Sample databases, offered on Home and in the Import data drawer: small graphs, imported in a
// click, with example queries for them. The data is in ui/samples/<id>.qm (its README.md says where
// each comes from). To add one, put its file there and an entry in SAMPLES:
//   setup   statements to run once it is imported, such as creating an index
//   art     a drawing of the graph's shape, 300 x 96: nodes [x, y, 1 if lit], edges [from, to]; an
//           edge between two lit nodes is lit too

import * as dbs from "./dbs.js";
import * as snippets from "./snippets.js";

export const SAMPLES = [
  {
    id: "family",
    icon: "users",
    title: "Family",
    tag: "First steps",
    size: "18 people, 5 cities",
    text: "Four generations of one family: marriages, parents, children and cities.",
    art: {
      nodes: [[150, 16, 1], [105, 46, 1], [195, 46], [75, 78, 1], [135, 78], [180, 78], [222, 78]],
      edges: [[0, 1], [0, 2], [1, 3], [1, 4], [2, 5], [2, 6]],
    },
    examples: [
      {
        title: "Over 50",
        text: "People aged 50 or more, oldest first",
        query: "MATCH (?n :Person)\nWHERE ?n.age >= 50\nRETURN ?n.name AS ?name, ?n.age AS ?age\nORDER BY ?age DESC",
      },
      {
        title: "Couples and their children",
        text: "Married pairs joined to the children they share",
        query: "MATCH (?h :Person)-[:Married]->(?w :Person), (?h)-[:Father]->(?c :Person), (?w)-[:Mother]->(?c)\nRETURN ?h.name AS ?father, ?w.name AS ?mother, ?c.name AS ?child",
      },
      {
        title: "Grandparents",
        text: "Two steps down the family tree",
        query: "MATCH (?g :Person)-[:Father]->(?p :Person)-[:Father]->(?c :Person)\nRETURN ?g.name AS ?grandfather, ?p.name AS ?father, ?c.name AS ?grandchild",
      },
      {
        title: "Who lives where",
        text: "People and their cities",
        query: "MATCH (?p :Person)-[:LivesIn]->(?c :City)\nRETURN ?p.name AS ?person, ?c.name AS ?city, ?c.country AS ?country",
      },
      {
        title: "How is everyone related to Liam?",
        text: "The shortest link to each relative: parents, marriages and siblings",
        query: "MATCH (LiamDoe)=[ANY SHORTEST ?link (:Father | ^:Father | :Mother | ^:Mother | :Married | ^:Married | :Sibling | ^:Sibling)+]=>(?who :Person)\nWHERE ?who.name != \"Liam Doe\"\nRETURN ?who.name AS ?relative, ?link\nORDER BY LEN(?link)",
      },
    ],
  },
  {
    id: "metro",
    icon: "route",
    title: "Metro",
    tag: "Path queries",
    size: "126 stations, 7 lines",
    text: "The real Santiago metro: its stations, lines and comunas, and the track in between.",
    art: {
      nodes: [[30, 30, 1], [75, 30, 1], [120, 48, 1], [165, 48, 1], [210, 66, 1], [255, 66, 1], [120, 14], [120, 80], [210, 30], [165, 84], [270, 30]],
      edges: [[0, 1], [1, 2], [2, 3], [3, 4], [4, 5], [6, 2], [2, 7], [8, 4], [7, 9], [8, 10]],
    },
    examples: [
      {
        title: "Shortest route",
        text: "Fewest stops from Pajaritos to Plaza de Puente Alto",
        query: "MATCH (Pajaritos)=[ANY SHORTEST ?route (:Next | ^:Next)+]=>(PlazaDePuenteAlto)\nRETURN ?route",
      },
      {
        title: "Fewest line changes",
        text: "From Maipú to every other comuna, changing lines as little as possible",
        query: "MATCH (ComunaMaipu)=[ANY SHORTEST ?trip ^:In / (:On / ^:On)+ / :In]=>(?to :Comuna)\nWHERE ?to.name != \"Maipú\"\nRETURN ?to.name AS ?comuna, ?trip\nORDER BY LEN(?trip), ?comuna",
      },
      {
        title: "Where lines meet",
        text: "Stations on two or more lines",
        query: "MATCH (?s :Station)-[:On]->(?l :Line)\nGROUP BY ?s.name HAVING ?lines > 1\nRETURN ?s.name AS ?station, COUNT(*) AS ?lines, COLLECT(?l.name) AS ?names\nORDER BY ?station",
      },
      {
        title: "Line by line",
        text: "Opening year and number of stations",
        query: "MATCH (?s :Station)-[:On]->(?l :Line)\nGROUP BY ?l\nRETURN ?l.name AS ?line, ?l.opened AS ?opened, COUNT(?s) AS ?stations\nORDER BY ?opened",
      },
      {
        title: "How the network grew",
        text: "Stations opened on each date, line by line",
        query: "MATCH (?s :Station)-[?on :On]->(?l :Line)\nGROUP BY ?on.opened, ?l.name\nRETURN ?on.opened AS ?opened, ?l.name AS ?line, COUNT(?s) AS ?stations, COLLECT(?s.name) AS ?names\nORDER BY ?opened",
      },
    ],
  },
  {
    id: "transfers",
    icon: "coins",
    title: "Transfers",
    tag: "Cycles and dates",
    size: "32 accounts, 186 transfers",
    text: "Made-up bank accounts and six months of transfers, with two rings hidden in them.",
    art: {
      nodes: [[150, 14, 1], [192, 72, 1], [108, 72, 1], [50, 30], [250, 30], [245, 80], [55, 82], [20, 58]],
      edges: [[0, 1], [1, 2], [2, 0], [3, 0], [4, 0], [5, 1], [6, 2], [7, 3], [4, 5]],
    },
    examples: [
      {
        title: "Money that comes back",
        text: "Three large transfers, in order, that end where they began",
        query: "MATCH (?a :Account)-[?t1 :Transfer]->(?b :Account), (?b)-[?t2 :Transfer]->(?c :Account), (?c)-[?t3 :Transfer]->(?a)\nWHERE ?t1.at < ?t2.at AND ?t2.at < ?t3.at\n  AND ?t1.amount > 5000 AND ?t2.amount > 5000 AND ?t3.amount > 5000\nRETURN ?a, ?t1.amount AS ?out, ?b, ?t2.amount AS ?then, ?c, ?t3.amount AS ?back, ?t3.at AS ?closed",
      },
      {
        title: "Largest transfers",
        text: "The ten biggest, with who sent and received them",
        query: "MATCH (?p :Person)-[:Owns]->(?a), (?a)-[?t :Transfer]->(?b), (?q :Person)-[:Owns]->(?b)\nRETURN ?p.name AS ?from, ?q.name AS ?to, ?t.amount AS ?amount, ?t.at AS ?at\nORDER BY ?amount DESC\nLIMIT 10",
      },
      {
        title: "Who received the most",
        text: "Total received per person",
        query: "MATCH (?p :Person)-[:Owns]->(?a :Account), (?from :Account)-[?t :Transfer]->(?a)\nGROUP BY ?p\nRETURN ?p.name AS ?person, SUM(?t.amount) AS ?received, COUNT(?t) AS ?transfers\nORDER BY ?received DESC",
      },
      {
        title: "Who ends up with Diego's money?",
        text: "From owner to owner, through up to three transfers",
        query: "MATCH (DiegoFuentes)=[ANY SHORTEST ?trail :Owns / :Transfer{1,3} / ^:Owns]=>(?who :Person)\nWHERE ?who.name != \"Diego Fuentes\"\nRETURN ?who.name AS ?person, ?trail\nORDER BY LEN(?trail), ?person",
      },
      {
        title: "More than one account",
        text: "People who own several",
        query: "MATCH (?p :Person)-[:Owns]->(?a :Account)\nGROUP BY ?p HAVING ?accounts > 1\nRETURN ?p.name AS ?person, COUNT(?a) AS ?accounts, COLLECT(DISTINCT ?a.bank) AS ?banks\nORDER BY ?person",
      },
    ],
  },
  {
    id: "nobel",
    icon: "award",
    title: "Nobel Prizes",
    tag: "Knowledge graph",
    size: "1,030 laureates, 1901 to 2026",
    text: "Every laureate, who taught them, where they studied and where they were born.",
    art: {
      nodes: [[40, 24, 1], [95, 60, 1], [150, 24, 1], [205, 60, 1], [260, 24, 1], [40, 76], [150, 82], [260, 76], [95, 14], [205, 14]],
      edges: [[0, 1], [1, 2], [2, 3], [3, 4], [5, 1], [6, 1], [6, 3], [7, 3], [8, 0], [8, 2], [9, 2], [9, 4]],
    },
    examples: [
      {
        title: "Laureates taught by laureates",
        text: "Winners whose doctoral advisor also won",
        query: "MATCH (?a :Laureate)-[:Advised]->(?b :Laureate), (?a)-[?w1 :Won]->(?p1), (?b)-[?w2 :Won]->(?p2)\nRETURN ?a.name AS ?advisor, ?p1.name AS ?prize, ?w1.year AS ?year, ?b.name AS ?student, ?p2.name AS ?student_prize, ?w2.year AS ?student_year\nORDER BY ?student_year DESC",
      },
      {
        title: "Where did Thomson's students come from?",
        text: "For each country, the closest of the people he taught, directly or through others, who was born there",
        query: "MATCH (JosephJohnThomson)=[ANY SHORTEST ?line :Advised+ / :BornIn]=>(?country)\nRETURN ?country.name AS ?country_name, ?line\nORDER BY LEN(?line), ?country_name",
      },
      {
        title: "Won more than once",
        text: "Laureates with two or more prizes",
        query: "MATCH (?l :Laureate)-[?w :Won]->(?p :Prize)\nGROUP BY ?l HAVING ?prizes > 1\nRETURN ?l.name AS ?laureate, COUNT(*) AS ?prizes, COLLECT(?p.name) AS ?fields, COLLECT(?w.year) AS ?years\nORDER BY ?prizes DESC, ?laureate",
      },
      {
        title: "Universities with most laureates",
        text: "Where they studied, and in which country",
        query: "MATCH (?l :Laureate)-[:StudiedAt]->(?u :University)\nOPTIONAL { (?u)-[:In]->(?c :Country) }\nGROUP BY ?u, ?c\nRETURN ?u.name AS ?university, ?c.name AS ?country, COUNT(DISTINCT ?l) AS ?laureates\nORDER BY ?laureates DESC\nLIMIT 15",
      },
      {
        title: "Gaps in the data",
        text: "Physics laureates since 2000 with no known advisor",
        query: "MATCH (?l :Person)-[?w :Won]->(Physics)\nWHERE ?w.year >= 2000 AND NOT EXISTS { (?a)-[:Advised]->(?l) }\nRETURN ?l.name AS ?laureate, ?w.year AS ?year\nORDER BY ?year DESC",
      },
    ],
  },
  {
    id: "imfd",
    icon: "book",
    title: "IMFD Research",
    tag: "Text search",
    size: "447 papers, 329 people",
    text: "Researchers of Chile's data institute (IMFD): major papers, topics and co-authors.",
    setup: ['CREATE BM25 INDEX "paper_title" WITH { property: "title", stopwords: "en" }'],
    art: {
      nodes: [[60, 48, 1], [125, 18, 1], [125, 48, 1], [125, 78, 1], [190, 30, 1], [190, 68], [250, 18], [250, 48], [250, 82], [20, 20], [20, 78]],
      edges: [[1, 0], [2, 0], [3, 0], [4, 1], [4, 2], [5, 3], [5, 2], [6, 4], [7, 4], [7, 5], [8, 5], [0, 9], [0, 10]],
    },
    examples: [
      {
        title: "Who works with whom",
        text: "Pairs with the most papers together",
        query: "MATCH (?a :Person)-[:Wrote]->(?p :Paper), (?b :Person)-[:Wrote]->(?p)\nWHERE ?a.name < ?b.name\nGROUP BY ?a.name, ?b.name\nRETURN ?a.name AS ?person, ?b.name AS ?with, COUNT(*) AS ?papers\nORDER BY ?papers DESC, ?person\nLIMIT 20",
      },
      {
        title: "What does Vicente's work build on?",
        text: "From Vicente Calisto's papers, through what they cite, to the topics behind them",
        query: "MATCH (VicenteCalisto)=[ANY SHORTEST ?trail :Wrote / :Cites+ / :About]=>(?topic :Topic)\nRETURN ?topic.name AS ?name, ?trail\nORDER BY LEN(?trail) DESC, ?name",
      },
      {
        title: "Search the titles",
        text: "Papers about \"path queries\" and who at IMFD wrote them",
        query: "CALL BM25_SEARCH(\"paper_title\", \"path queries\", 15) YIELD ?object AS ?p, ?score\nMATCH (?who :IMFD)-[:Wrote]->(?p)\nGROUP BY ?p, ?score\nRETURN ?p.title AS ?title, ?p.year AS ?year, COLLECT(?who.name) AS ?imfd, ?score\nORDER BY ?score DESC",
      },
      {
        title: "Bridges between areas",
        text: "IMFD people with papers in both computer science and social sciences",
        query: "MATCH (?who :IMFD)-[:Wrote]->(?a :Paper), (?a)-[:In]->(FieldComputerScience),\n  (?who)-[:Wrote]->(?b :Paper), (?b)-[:In]->(FieldSocialSciences)\nGROUP BY ?who\nRETURN ?who.name AS ?name, COUNT(DISTINCT ?a) AS ?computing, COUNT(DISTINCT ?b) AS ?social\nORDER BY ?name",
      },
      {
        title: "What MillenniumDB builds on",
        text: "Earlier papers it cites, directly or through others",
        query: "MATCH (?m :Paper {title: \"MillenniumDB: An Open-Source Graph Database System\"}),\n  (?m)=[ANY SHORTEST ?trail :Cites+]=>(?p :Paper)\nRETURN ?p.year AS ?year, ?p.title AS ?title, ?trail\nORDER BY ?year",
      },
    ],
  },
  {
    id: "packages",
    icon: "package",
    title: "Packages",
    tag: "Dependencies",
    size: "162 packages, 82 advisories",
    text: "An app on real npm packages: what each one installs, licences and known vulnerabilities.",
    art: {
      nodes: [[40, 48, 1], [105, 22], [105, 74, 1], [175, 14], [175, 48], [175, 80, 1], [250, 34], [250, 72, 1]],
      edges: [[0, 1], [0, 2], [1, 3], [1, 4], [2, 4], [2, 5], [4, 6], [5, 7], [4, 7]],
    },
    examples: [
      {
        title: "Which known bugs reach my app?",
        text: "From the app, through its packages, to each advisory; the most serious first",
        query: "MATCH (MyShop)=[ANY SHORTEST ?how :DependsOn+ / ^:Affects]=>(?bug :Advisory)\nRETURN ?bug.score AS ?score, ?bug.title AS ?title, ?how\nORDER BY ?score DESC",
      },
      {
        title: "Why is this installed?",
        text: "Every chain from the app to one small package",
        query: "MATCH (MyShop)=[ALL SIMPLE ?why :DependsOn+]=>(\"ms@2.0.0\")\nRETURN ?why",
      },
      {
        title: "Most serious first",
        text: "Advisories that affect the app, by score",
        query: "MATCH (?v :Advisory)-[:Affects]->(?p :Package)\nWHERE ?v.score >= 9\nRETURN ?p, ?v.score AS ?score, ?v.cve AS ?cve, ?v.title AS ?title\nORDER BY ?score DESC",
      },
      {
        title: "Installed twice",
        text: "Packages present in several versions",
        query: "MATCH (?p :Package)\nGROUP BY ?p.name HAVING ?versions > 1\nRETURN ?p.name AS ?package, COUNT(*) AS ?versions, COLLECT(?p.version) AS ?which\nORDER BY ?versions DESC, ?package",
      },
      {
        title: "No licence on record",
        text: "Packages whose licence is unknown",
        query: "MATCH (?p :Package)\nWHERE NOT EXISTS { (?p)-[:LicensedUnder]->(?l) }\nRETURN ?p, ?p.published AS ?published",
      },
    ],
  },
];

// ---------- Copies ----------
// A sample can be imported many times: to the browser, saved or temporary, and to servers, under any name.
// Each copy is a database of its own, with a collection of the sample's queries for it. Home runs its
// questions on one of them: the one chosen on the sample's card, or else the first one found.

const KEY = "tucodb.samples.v1"; // { sample id: link (snippets.js) to the copy chosen on its card }
const loading = new Map(); // sample id -> promise of its database

/** The copies that are here now, the browser's first. A server doesn't say what a database came from: the
 *  collection made with it does. */
export const copies = (sample) => dbs.all().filter((d) => d.sample === sample.id || snippets.collectionsOf(d).some((c) => c.sample === sample.id));

function choices() {
  try { return JSON.parse(localStorage.getItem(KEY) ?? "{}") ?? {}; } catch { return {}; }
}

/** The copy Home uses, or null if there is none. */
export function find(sample) {
  const all = copies(sample);
  const chosen = choices()[sample.id];
  return all.find((d) => chosen && snippets.sameLink(snippets.linkTo(d), chosen)) ?? all.find((d) => !dbs.trouble(d)) ?? all[0] ?? null;
}

/** Make Home use this copy. */
export function choose(sample, db) {
  try { localStorage.setItem(KEY, JSON.stringify({ ...choices(), [sample.id]: snippets.linkTo(db) })); } catch { /* until the page closes, the first one */ }
}

/** The copy Home uses, or else a new one in this browser (once, even if asked twice). */
export function load(sample) {
  const have = find(sample);
  if (have) return Promise.resolve(have);
  if (!loading.has(sample.id)) {
    const making = create(sample, { name: dbs.suggestName(sample.id) }).then(({ db }) => db).finally(() => loading.delete(sample.id));
    loading.set(sample.id, making);
  }
  return loading.get(sample.id);
}

/** Make a copy, and the collection of its queries. where: { name, server?, temporary? } (dbs.load). */
export async function create(sample, where) {
  const res = await fetch(`samples/${sample.id}.qm`);
  if (!res.ok) throw new Error(`Could not fetch the sample (${res.status})`);
  const file = new File([await res.text()], `${sample.id}.qm`);
  const result = await dbs.load({ ...where, kind: "qm", file, sample: sample.id, setup: sample.setup });
  snippets.addSampleCollection(sample, result.db);
  return result;
}

export const isLoading = (sample) => dbs.pending().some((d) => d.sample === sample.id && !d.server);

/** Whether a collection is just as the sample made it: nothing of the user's is in it. */
export function isUntouched(c) {
  const sample = SAMPLES.find((x) => x.id === c.sample);
  return !!sample && snippets.inCollection(c.name).every((sn) => sample.examples.some((ex) => ex.title === sn.name && ex.query === sn.text));
}
