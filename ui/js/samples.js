// Sample databases for Home: small graphs loaded into memory in a click, with example queries for
// them. Their .qm files live in ui/samples/ (copied from integration_tests/, minus test-only bits).

import * as dbs from "./dbs.js";

export const FAMILY = {
  id: "family",
  name: "family",
  file: "samples/family.qm",
  title: "Family",
  text: "Four generations of one family: 18 people, who is married to whom, parents and children, siblings, and the cities some of them live in.",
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
      title: "Children per father",
      text: "Grouping and counting",
      query: "MATCH (?f :Person)-[:Father]->(?c :Person)\nGROUP BY ?f\nRETURN ?f.name AS ?father, COUNT(?c) AS ?children\nORDER BY ?children DESC",
    },
    {
      title: "Arthur's descendants",
      text: "A path query: everyone descended from him",
      query: "MATCH (N4)=[ANY SHORTEST ?path (:Father | :Mother)+]=>(?d :Person)\nRETURN ?d.name AS ?descendant, ?path",
    },
  ],
};

let loading = null;

/** The sample's database: the one already loaded from it, else load it (once, even if asked twice). */
export function load(sample = FAMILY) {
  const have = dbs.all().find((d) => d.sample === sample.id);
  if (have) return Promise.resolve(have);
  loading ??= (async () => {
    try {
      const res = await fetch(sample.file);
      if (!res.ok) throw new Error(`Could not fetch the sample (${res.status})`);
      const file = new File([await res.text()], `${sample.name}.qm`);
      const { db } = await dbs.load({ kind: "qm", file, name: dbs.suggestName(sample.name) });
      db.sample = sample.id;
      return db;
    } finally {
      loading = null;
    }
  })();
  return loading;
}

export const isLoaded = (sample = FAMILY) => dbs.all().some((d) => d.sample === sample.id);
