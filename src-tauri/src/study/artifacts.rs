use super::*;
#[derive(Clone,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct Artifact{pub id:String,pub collection_id:String,pub kind:String,pub title:String,pub version:i64,pub parent_id:Option<String>,pub snapshot_id:String,pub body:Value,pub created:i64}
fn row(r:&rusqlite::Row)->rusqlite::Result<Artifact>{let raw:String=r.get(7)?;Ok(Artifact{id:r.get(0)?,collection_id:r.get(1)?,kind:r.get(2)?,title:r.get(3)?,version:r.get(4)?,parent_id:r.get(5)?,snapshot_id:r.get(6)?,body:serde_json::from_str(&raw).map_err(|e|rusqlite::Error::FromSqlConversionFailure(7,rusqlite::types::Type::Text,Box::new(e)))?,created:r.get(8)?})}
pub fn get(c:&Connection,id:&str)->Result<Artifact,String>{c.query_row("SELECT * FROM artifacts WHERE id=?1",[id],row).map_err(error)}
pub fn list(c:&Connection,id:Option<&str>)->Result<Value,String>{let mut q=c.prepare("SELECT * FROM artifacts WHERE (?1 IS NULL OR collection_id=?1) ORDER BY created DESC,rowid DESC").map_err(error)?;let rows=q.query_map([id],row).map_err(error)?.collect::<Result<Vec<_>,_>>().map_err(error)?;Ok(json!(rows))}
pub fn insert(c:&Connection,collection:&str,kind:&str,mut body:Value,snapshot:&str,parent:Option<&str>)->Result<Artifact,String>{
    validate(kind,&body)?;
    if let Some(parent)=parent{let old=get(c,parent)?;if old.collection_id!=collection || old.kind!=kind{return Err("Regeneration must use the same collection and tool".into());}}
    // IDs belong to the application, not the language model.
    let key=match kind{"quiz"=>"questions","flashcards"=>"cards","slides"=>"slides","mindmap"=>"nodes",_=>"rows"};
    if let Some(rows)=body[key].as_array_mut(){for item in rows{if item.is_object() && kind!="mindmap"{item["id"]=json!(uuid::Uuid::new_v4().to_string());}}}
    if kind=="mindmap"{let original=body["nodes"].as_array().unwrap().clone();let ids:Vec<String>=original.iter().map(|_|uuid::Uuid::new_v4().to_string()).collect();let remap:std::collections::HashMap<String,String>=original.iter().zip(&ids).map(|(node,id)|(node["id"].as_str().unwrap().to_string(),id.clone())).collect();for (node,id) in body["nodes"].as_array_mut().unwrap().iter_mut().zip(ids){if let Some(parent)=node["parentId"].as_str().and_then(|old|remap.get(old)){node["parentId"]=json!(parent);}node["id"]=json!(id);}}
    let a=Artifact{id:uuid::Uuid::new_v4().to_string(),collection_id:collection.into(),kind:kind.into(),title:body["title"].as_str().unwrap_or(kind).chars().take(200).collect(),version:1,parent_id:parent.map(String::from),snapshot_id:snapshot.into(),body,created:now()};
    c.execute("INSERT INTO artifacts VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![a.id,a.collection_id,a.kind,a.title,a.version,a.parent_id,a.snapshot_id,a.body.to_string(),a.created]).map_err(error)?;Ok(a)
}
pub fn update(c:&Connection,old:&Artifact,next:&Artifact)->Result<(),String>{
    let tx=c.unchecked_transaction().map_err(error)?;
    if old.kind=="flashcards"{for card in next.body["cards"].as_array().unwrap(){let previous=old.body["cards"].as_array().unwrap().iter().find(|p|p["id"]==card["id"]);if previous.is_none_or(|p|p["front"]!=card["front"]||p["back"]!=card["back"]){tx.execute("DELETE FROM reviews WHERE artifact_id=?1 AND card_id=?2",params![next.id,card["id"].as_str()]).map_err(error)?;}}}
    tx.execute("UPDATE artifacts SET title=?2,version=?3,body=?4 WHERE id=?1",params![next.id,next.title,next.version,next.body.to_string()]).map_err(error)?;tx.commit().map_err(error)
}
pub fn parse(text:&str)->Result<Value,String>{let text=text.trim();let text=if text.starts_with("```"){text.lines().skip(1).collect::<Vec<_>>().join("\n").trim_end_matches('`').trim().to_string()}else{text.into()};serde_json::from_str(&text).map_err(|e|format!("Invalid generated structure: {e}. Retry explicitly."))}
fn array<'a>(v:&'a Value,key:&str)->Result<&'a Vec<Value>,String>{let a=v[key].as_array().ok_or_else(||format!("Missing {key} list"))?;if a.is_empty()||a.len()>500{return Err(format!("{key} must contain 1–500 items"));}Ok(a)}
fn text(v:&Value,key:&str)->Result<(),String>{if !v[key].as_str().is_some_and(|s|!s.trim().is_empty()&&s.len()<=50000){return Err(format!("Invalid {key}"));}Ok(())}
fn filled(v:&Value,key:&str)->Result<(),String>{text(v,key).map_err(|_|format!("the {key} is empty or too long"))}
/// Checks one list entry and names it in the message, so the editor can show it there.
fn each(items:&[Value],name:&str,check:impl Fn(&Value)->Result<(),String>)->Result<(),String>{for (i,item) in items.iter().enumerate(){check(item).map_err(|e|format!("{name} {}: {e}",i+1))?;}Ok(())}
pub fn validate(kind:&str,v:&Value)->Result<(),String>{
    if v.to_string().len()>8*1024*1024{return Err("Artifact exceeds 8 MB".into());}text(v,"title")?;
    match kind{
        "table"=>{let cols=array(v,"columns")?;if cols.len()>20||cols.iter().any(|c|c.as_str().is_none()){return Err("Use up to 20 text columns".into());}each(array(v,"rows")?,"Row",|row|{let cells=row["cells"].as_array().ok_or("the cells are missing")?;if cells.len()!=cols.len()||cells.iter().any(|v|!v.is_string()&&!v.is_null()){return Err("the cells do not match the columns".into());}Ok(())})?;},
        "quiz"=>each(array(v,"questions")?,"Question",|q|{filled(q,"question")?;filled(q,"explanation")?;let opts=q["options"].as_array().filter(|o|(2..=6).contains(&o.len())&&o.iter().all(Value::is_string)).ok_or("use 2 to 6 answer options")?;if q["answer"].as_u64().is_none_or(|n|n>=opts.len() as u64){return Err("choose the correct answer".into());}Ok(())})?,
        "flashcards"=>each(array(v,"cards")?,"Card",|c|{filled(c,"front")?;filled(c,"back")})?,
        "slides"=>for s in array(v,"slides")?{text(s,"title")?;if !s["bullets"].as_array().is_some_and(|a|a.len()<=12&&a.iter().all(Value::is_string))||!s["notes"].is_string(){return Err("Invalid slide bullets or speaker notes".into());}},
        "mindmap"=>{let nodes=array(v,"nodes")?;let mut ids=HashSet::new();for n in nodes{text(n,"id")?;text(n,"label")?;if !ids.insert(n["id"].as_str().unwrap()){return Err("Duplicate mind-map node".into());}}if nodes.iter().filter(|n|n["parentId"].is_null()).count()!=1{return Err("Mind map must have one root".into());}for n in nodes{let mut parent=&n["parentId"];let mut depth=1;while !parent.is_null(){let next=nodes.iter().find(|p|p["id"]==*parent).ok_or("Missing parent node")?;depth+=1;if depth>6{return Err("Mind map must be acyclic and at most six levels deep".into());}parent=&next["parentId"];}}},
        "podcast"=>{
            let transcript_ok=v["transcript"].as_str().is_some_and(|s|!s.trim().is_empty()&&s.len()<=50_000);
            let segments_ok=v.get("segments").is_some_and(|s|s.as_array().is_some_and(|a|!a.is_empty()));
            if !transcript_ok && !segments_ok {return Err("Invalid transcript".into());}
            if let Some(transcript)=v.get("transcript") {if !transcript.is_null(){
                let valid_empty=transcript.as_str().is_some_and(|s|s.trim().is_empty()) && segments_ok;
                if !valid_empty {text(v,"transcript")?;}
            }}
            let mut speaker_ids=HashSet::new();
            if let Some(speakers)=v.get("speakers") {if !speakers.is_null(){
                let list=array(v,"speakers")?;
                if list.len()>12 {return Err("Use up to 12 podcast speakers".into());}
                for speaker in list {
                    text(speaker,"id")?;text(speaker,"name")?;text(speaker,"role")?;
                    if !speaker_ids.insert(speaker["id"].as_str().unwrap()) {return Err("Duplicate podcast speaker".into());}
                }
            }}
            if let Some(segments)=v.get("segments") {if !segments.is_null(){
                let list=array(v,"segments")?;
                if list.len()>500 {return Err("Podcast has too many segments".into());}
                for segment in list {
                    let speaker=segment["speakerId"].as_str().filter(|s|!s.trim().is_empty()).ok_or("Invalid segment speakerId")?;
                    text(segment,"text")?;
                    if let Some(pause)=segment.get("pauseMs") {if !pause.is_null() {if !pause.as_u64().is_some_and(|ms|ms<=5_000){return Err("Invalid segment pauseMs".into());}}}
                    if !speaker_ids.is_empty() && !speaker_ids.contains(speaker) {return Err("Podcast segment references an unknown speaker".into());}
                }
            }}
        },
        _=>return Err("Unknown study tool".into())
    }Ok(())
}
pub fn find_outside_sources(v:&Value,snap:&Snapshot)->Result<Vec<String>,String>{
    fn walk(v:&Value,selected:&HashSet<String>,order:&mut Vec<String>,seen:&mut HashSet<String>)->Result<(),String>{
        match v{
            Value::Object(o)=>{
                if let Some(sources)=o.get("sourceIds"){
                    let a=sources.as_array().ok_or("Invalid source references")?;
                    for id in a {
                        let id=id.as_str().ok_or("Invalid source references")?;
                        let normalized=normalize_key(id);
                        if !selected.contains(id) && !selected.contains(&normalized) && seen.insert(id.to_string()) {
                            order.push(id.to_string());
                        }
                    }
                }
                for value in o.values(){walk(value,selected,order,seen)?;}
            }
            Value::Array(a)=>for value in a{walk(value,selected,order,seen)?;},
            _=>()
        }
        Ok(())
    }
    let mut selected=HashSet::new();
    for s in &snap.sources {
        selected.insert(s.id.clone());
        selected.insert(normalize_key(&s.id));
    }
    let mut order=Vec::new();
    let mut seen=HashSet::new();
    walk(v,&selected,&mut order,&mut seen)?;
    Ok(order)
}
pub fn validate_sources(v:&Value,snap:&Snapshot)->Result<(),String>{
    if find_outside_sources(v,snap)?.is_empty(){Ok(())}
    else{Err("Generated material cites a source outside this selection".into())}
}
/// Podcasts are written in several steps by `podcast_script` instead.
pub fn prompt(kind:&str)->Result<&'static str,String>{Ok(match kind{
"table"=>r#"Schema: {"title":"...","shortfall":"","columns":["..."],"rows":[{"cells":["..."],"sourceIds":["..."]}]}. Choose 4–8 useful columns. Unknown facts must be null; never invent data."#,
"quiz"=>r#"Schema: {"title":"...","shortfall":"","questions":[{"question":"...","options":["...","...","...","..."],"answer":0,"explanation":"...","sourceIds":["..."]}]}. Target 10 single-answer questions; answer is the zero-based correct option."#,
"flashcards"=>r#"Schema: {"title":"...","shortfall":"","cards":[{"front":"...","back":"...","sourceIds":["..."]}]}. Target 20 concise cards."#,
"slides"=>r#"Schema: {"title":"...","shortfall":"","slides":[{"title":"...","bullets":["..."],"notes":"Speaker notes","sourceIds":["..."]}]}. Produce 6–12 slides; slide 1 is a crisp title/overview slide; at most 6 bullets per slide, at most 18 words per bullet, and speaker notes at most 80 words per slide."#,
"mindmap"=>r#"Schema: {"title":"...","shortfall":"","nodes":[{"id":"root","parentId":null,"label":"...","sourceIds":["..."]},{"id":"child","parentId":"root","label":"...","sourceIds":["..."]}]}. One root, unique IDs, no cycles, at most 6 levels."#,
_=>return Err("Unknown tool".into())})}
/// The new interval in days and the next due time. `intervalFor` in
/// `src/utils/reviewSchedule.ts` shows the same numbers under the buttons.
pub fn schedule(previous:i64,rating:&str,at:i64)->Result<(i64,i64),String>{
    let previous=previous.clamp(0,365);
    let days=match rating{
        // A lapse comes back in ten minutes but keeps a quarter of what was
        // learned: starting a well known card at zero would repeat it for weeks.
        "again"=>if previous==0{0}else{(previous/4).max(1)},
        // Still remembered, so the interval grows, if only a little.
        "hard"=>if previous==0{1}else{(previous*6/5).max(previous+1)},
        "good"=>if previous==0{1}else{previous*2},
        "easy"=>if previous==0{4}else{previous*3},
        _=>return Err("Invalid review rating".into()),
    }.min(365);
    let due=at.saturating_add(if rating=="again"{600}else{days*86400});
    Ok((days,due))
}
pub fn review(c:&Connection,id:&str,card:&str,rating:&str,at:i64)->Result<Value,String>{let a=get(c,id)?;if a.kind!="flashcards"||!a.body["cards"].as_array().unwrap().iter().any(|v|v["id"]==card){return Err("Card not found".into());}let old=c.query_row("SELECT interval_days FROM reviews WHERE artifact_id=?1 AND card_id=?2",params![id,card],|r|r.get(0)).optional().map_err(error)?.unwrap_or(0);let (interval,due)=schedule(old,rating,at)?;let tx=c.unchecked_transaction().map_err(error)?;tx.execute("INSERT INTO reviews VALUES(?1,?2,?3,?4) ON CONFLICT(artifact_id,card_id) DO UPDATE SET interval_days=excluded.interval_days,due=excluded.due",params![id,card,interval,due]).map_err(error)?;tx.execute("INSERT INTO review_events VALUES(?1,?2,?3,?4,?5,?6)",params![uuid::Uuid::new_v4().to_string(),id,card,rating,at,due]).map_err(error)?;tx.commit().map_err(error)?;reviews(c,id)}
pub fn reviews(c:&Connection,id:&str)->Result<Value,String>{let mut q=c.prepare("SELECT card_id,interval_days,due FROM reviews WHERE artifact_id=?1").map_err(error)?;let rows=q.query_map([id],|r|Ok(json!({"cardId":r.get::<_,String>(0)?,"intervalDays":r.get::<_,i64>(1)?,"due":r.get::<_,i64>(2)?}))).map_err(error)?.collect::<Result<Vec<_>,_>>().map_err(error)?;Ok(json!(rows))}
pub fn attempt(c:&Connection,id:&str,answers:Value)->Result<Value,String>{let a=get(c,id)?;if a.kind!="quiz"{return Err("Not a quiz".into());}let questions=a.body["questions"].as_array().unwrap();let answers=answers.as_array().ok_or("Invalid answers")?;if answers.len()!=questions.len(){return Err("Answer every question".into());}let mut score=0;for (q,answer) in questions.iter().zip(answers){let n=answer.as_u64().ok_or("Answer every question")?;if n>=q["options"].as_array().unwrap().len() as u64{return Err("Invalid choice".into());}if q["answer"].as_u64()==Some(n){score+=1;}}c.execute("INSERT INTO attempts VALUES(?1,?2,?3,?4,?5,?6)",params![uuid::Uuid::new_v4().to_string(),id,json!({"answers":answers,"artifactVersion":a.version}).to_string(),score,questions.len() as i64,now()]).map_err(error)?;attempts(c,id)}
pub fn attempts(c:&Connection,id:&str)->Result<Value,String>{let mut q=c.prepare("SELECT score,total,created FROM attempts WHERE artifact_id=?1 ORDER BY rowid DESC").map_err(error)?;let rows=q.query_map([id],|r|Ok(json!({"score":r.get::<_,i64>(0)?,"total":r.get::<_,i64>(1)?,"created":r.get::<_,i64>(2)?}))).map_err(error)?.collect::<Result<Vec<_>,_>>().map_err(error)?;Ok(json!(rows))}
#[cfg(test)]mod tests{use super::*;
#[test]fn scheduling_is_deterministic(){assert_eq!(schedule(0,"again",100).unwrap(),(0,700));assert_eq!(schedule(0,"good",100).unwrap(),(1,86500));assert_eq!(schedule(4,"good",0).unwrap().0,8);assert_eq!(schedule(0,"easy",0).unwrap().0,4);assert_eq!(schedule(200,"easy",0).unwrap().0,365);assert_eq!(schedule(100,"hard",0).unwrap().0,120);}
#[test]fn hard_and_again_keep_what_was_learned(){
    let next=|previous,rating|schedule(previous,rating,0).unwrap().0;
    // Hard grows a learned card and never sends it back to one day.
    assert_eq!(next(0,"hard"),1);assert_eq!(next(1,"hard"),2);assert_eq!(next(4,"hard"),5);assert_eq!(next(60,"hard"),72);assert_eq!(next(365,"hard"),365);
    // Again comes back in ten minutes and keeps a quarter of the interval.
    assert_eq!(schedule(60,"again",100).unwrap(),(15,700));assert_eq!(schedule(2,"again",100).unwrap(),(1,700));assert_eq!(schedule(0,"again",100).unwrap(),(0,700));
    let mut interval=0;let seen:Vec<i64>=["good","good","good","again","good","hard","easy"].iter().map(|rating|{interval=next(interval,rating);interval}).collect();
    assert_eq!(seen,[1,2,4,1,2,3,9]);
}
#[test]fn validation_names_the_item_at_fault(){
    let quiz=json!({"title":"Quiz","questions":[{"question":"q","explanation":"e","options":["a","b"],"answer":0},{"question":"q","explanation":"e","options":["a","b"],"answer":-1}]});
    assert_eq!(validate("quiz",&quiz).unwrap_err(),"Question 2: choose the correct answer");
    let one=json!({"title":"Quiz","questions":[{"question":"q","explanation":"e","options":["a"],"answer":0}]});
    assert_eq!(validate("quiz",&one).unwrap_err(),"Question 1: use 2 to 6 answer options");
    assert_eq!(validate("flashcards",&json!({"title":"Cards","cards":[{"front":"f","back":"b"},{"front":" ","back":"b"}]})).unwrap_err(),"Card 2: the front is empty or too long");
    assert_eq!(validate("table",&json!({"title":"T","columns":["a"],"rows":[{"cells":["x"]},{"cells":[]}]})).unwrap_err(),"Row 2: the cells do not match the columns");
}
#[test]fn reject_invalid_quiz_and_cycles(){assert!(validate("quiz",&json!({"title":"Quiz","questions":[{"question":"q","explanation":"e","options":["a","b"],"answer":2}]})).is_err());assert!(validate("mindmap",&json!({"title":"Map","nodes":[{"id":"a","label":"a","parentId":"b"},{"id":"b","label":"b","parentId":"a"}]})).is_err());}
#[test]fn mindmap_accepts_five_levels_and_rejects_deeper_or_cyclic_trees(){
    let tree = |levels: usize| {
        let mut nodes = vec![json!({"id":"n1","label":"Level 1","parentId":null,"sourceIds":[]})];
        for level in 2..=levels {
            nodes.push(json!({
                "id": format!("n{level}"),
                "label": format!("Level {level}"),
                "parentId": format!("n{}", level - 1),
                "sourceIds": []
            }));
        }
        json!({"title":"Map","nodes":nodes})
    };
    validate("mindmap", &tree(5)).expect("5-level mind map must pass");
    validate("mindmap", &tree(6)).expect("6-level mind map must pass");
    let slides_prompt = prompt("slides").unwrap();
    assert!(slides_prompt.contains("Produce 6–12 slides"));
    assert!(slides_prompt.contains("at most 6 bullets per slide, at most 18 words per bullet"));
    assert!(slides_prompt.contains("speaker notes at most 80 words per slide"));
    let deep = validate("mindmap", &tree(7)).unwrap_err();
    assert!(deep.contains("at most six levels deep"), "{deep}");
    let cycle = json!({"title":"Map","nodes":[
        {"id":"root","label":"Root","parentId":null},
        {"id":"a","label":"A","parentId":"b"},
        {"id":"b","label":"B","parentId":"a"}
    ]});
    let err = validate("mindmap", &cycle).unwrap_err();
    assert!(err.contains("acyclic"), "{err}");
}
#[test]fn find_outside_sources_extracts_exact_offending_ids_in_order(){
    let snap=Snapshot{id:"snap".into(),sources:vec![Source{id:"note:selected".into(),title:"Selected".into(),path:"Selected.md".into(),hash:String::new(),text:String::new(),missing:false,kind:"note".into(),url:None,retrieved_at:None}],context:String::new(),excerpts:false,created:0};
    let body=json!({
        "title":"Quiz",
        "shortfall":"Needs [[Johann Sebastian Bach]]",
        "questions":[
            {"question":"Q1","sourceIds":["note:selected","note:ghost"]},
            {"question":"Q2","sourceIds":["note:ghost","ghost2","note:selected"]}
        ]
    });
    assert_eq!(find_outside_sources(&body,&snap).unwrap(),vec!["note:ghost".to_string(),"ghost2".to_string()]);
    assert!(validate_sources(&body,&snap).is_err());
    assert!(validate_sources(&json!({"title":"Cards","cards":[{"front":"F","back":"B","sourceIds":["note:selected"]}]}),&snap).is_ok());
    assert!(find_outside_sources(&json!({"sourceIds":"not-an-array"}),&snap).is_err());
    // Legacy bare IDs resolve against the normalized snapshot source ID.
    let bare=json!({"title":"Cards","cards":[{"front":"F","back":"B","sourceIds":["selected"]}]});
    assert!(find_outside_sources(&bare,&snap).unwrap().is_empty());
}
}
#[cfg(test)]mod persistence_tests{
 use super::*;
 #[test]fn reviews_attempts_and_card_edits_are_durable(){let c=Connection::open_in_memory().unwrap();super::super::migrate(&c).unwrap();let card=insert(&c,"c","flashcards",json!({"title":"Cards","cards":[{"front":"Q","back":"A","sourceIds":[]}]}),"snapshot",None).unwrap();let id=card.body["cards"][0]["id"].as_str().unwrap();review(&c,&card.id,id,"easy",1000).unwrap();assert_eq!(reviews(&c,&card.id).unwrap()[0]["due"],json!(1000+4*86400));let mut unchanged=card.clone();unchanged.version+=1;update(&c,&card,&unchanged).unwrap();assert_eq!(reviews(&c,&card.id).unwrap().as_array().unwrap().len(),1);let mut edited=unchanged.clone();edited.body["cards"][0]["back"]=json!("Changed");edited.version+=1;update(&c,&unchanged,&edited).unwrap();assert_eq!(reviews(&c,&card.id).unwrap(),json!([]));let events:i64=c.query_row("SELECT count(*) FROM review_events",[],|r|r.get(0)).unwrap();assert_eq!(events,1);let quiz=insert(&c,"c","quiz",json!({"title":"Quiz","questions":[{"question":"Q","options":["A","B"],"answer":1,"explanation":"Because","sourceIds":[]}]}),"s",None).unwrap();assert!(attempt(&c,&quiz.id,json!([null])).is_err());assert_eq!(attempt(&c,&quiz.id,json!([1])).unwrap()[0]["score"],1);let version=insert(&c,"c","flashcards",card.body.clone(),"new-snapshot",Some(&card.id)).unwrap();assert_ne!(version.id,card.id);assert!(reviews(&c,&version.id).unwrap().as_array().unwrap().is_empty());assert_eq!(get(&c,&card.id).unwrap().body["cards"][0]["back"],"Changed");}
 #[test]fn every_tool_has_a_valid_fixture(){let fixtures=vec![("table",json!({"title":"Table","columns":["A"],"rows":[{"cells":[null],"sourceIds":[]}]})),("quiz",json!({"title":"Quiz","questions":[{"question":"Q","options":["A","B"],"answer":0,"explanation":"A","sourceIds":[]}]})),("flashcards",json!({"title":"Cards","cards":[{"front":"Q","back":"A","sourceIds":[]}]})),("slides",json!({"title":"Slides","slides":[{"title":"Title","bullets":["Point"],"notes":"Notes","sourceIds":[]}]})),("mindmap",json!({"title":"Map","nodes":[{"id":"root","label":"Root","parentId":null,"sourceIds":[]}]})),("podcast",json!({"title":"Audio","transcript":"Transcript","sourceIds":[]}))];let c=Connection::open_in_memory().unwrap();super::super::migrate(&c).unwrap();for (kind,body)in fixtures{validate(kind,&body).unwrap();let a=insert(&c,"c",kind,body.clone(),"s",None).unwrap();assert_eq!(get(&c,&a.id).unwrap().kind,kind);if kind=="mindmap"{assert!(a.body["nodes"][0]["id"].as_str().unwrap().parse::<uuid::Uuid>().is_ok());}if kind!="podcast"{assert!(!prompt(kind).unwrap().is_empty());}}}
}
