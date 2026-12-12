use crate::{
    app::AppState,
    providers::embedding_namespace,
    types::{AppConfig, SearchHit, SearchRequest, SearchResponse},
};
use anyhow::{Result, bail, ensure};
use std::{collections::HashMap, sync::Arc, time::Instant};

pub(crate) const MAX_ROOT_FILTERS: usize = 100;

pub async fn search(state: Arc<AppState>, request: SearchRequest) -> Result<SearchResponse> {
    let config = state.config.get();
    search_with_config(state, request, &config).await
}

pub(crate) async fn search_with_config(
    state: Arc<AppState>,
    mut request: SearchRequest,
    config: &AppConfig,
) -> Result<SearchResponse> {
    let started = Instant::now();
    request.query = request.query.trim().into();
    ensure!(!request.query.is_empty(), "请输入检索内容");
    ensure!(
        request.query.chars().count() <= 8000,
        "检索内容不能超过 8000 个字符"
    );
    ensure!(
        ["keyword", "vector", "hybrid"].contains(&request.mode.as_str()),
        "检索模式无效"
    );
    ensure!(
        (1..=50).contains(&request.top_k),
        "返回结果数量应在 1 至 50 之间"
    );
    ensure!(
        request.root_ids.len() <= MAX_ROOT_FILTERS && request.extensions.len() <= 100,
        "过滤条件过多"
    );
    if let Some(directory) = request.directory.clone() {
        let engine = state.engine.clone();
        tokio::task::spawn_blocking(move || engine.validate_directory_scope(&directory)).await??;
    }
    let candidate_k = config.rag.candidate_k.max(request.top_k).min(500);
    let mut warnings = vec![];
    let hybrid = request.mode == "hybrid";
    let vector_weight = config.rag.vector_weight;
    let keyword_only = hybrid && vector_weight == 0.0;
    let vector_only = hybrid && vector_weight == 1.0;
    let keyword_search = || async {
        let engine = state.engine.clone();
        let request = request.clone();
        tokio::task::spawn_blocking(move || engine.keyword_search(&request, candidate_k)).await?
    };
    let keyword_future = async {
        if request.mode == "vector" || vector_only {
            return Ok(Vec::new());
        }
        keyword_search().await
    };
    let vector_future = async {
        if request.mode == "keyword" || keyword_only {
            return Ok(Vec::new());
        }
        let id = request
            .embedding_model_id
            .as_ref()
            .or(config.rag.embedding_model_id.as_ref());
        let Some(model) = id.and_then(|id| {
            config
                .models
                .iter()
                .find(|model| &model.id == id && model.kind == "embedding")
        }) else {
            bail!("请先在模型设置中选择 Embedding 模型并生成向量索引");
        };
        let namespace = embedding_namespace(model);
        let engine = state.engine.clone();
        let check_namespace = namespace.clone();
        let ready =
            tokio::task::spawn_blocking(move || engine.has_embeddings(&check_namespace)).await??;
        ensure!(ready, "当前 Embedding 模型的向量索引尚未就绪");
        let mut vectors = state
            .providers
            .embed(model, &[request.query.clone()])
            .await?;
        let query = vectors.remove(0);
        let engine = state.engine.clone();
        let request = request.clone();
        tokio::task::spawn_blocking(move || {
            engine.vector_search(&request, &namespace, &query, candidate_k)
        })
        .await?
    };
    let (lexical, vector) = tokio::join!(keyword_future, vector_future);
    let mut lexical = lexical?;
    if request.mode != "vector" && !vector_only {
        crate::cloud::augment_keyword(&state, &request, &mut lexical, candidate_k, &mut warnings)
            .await;
    }
    let (vector, fusion_weight) = match vector {
        Ok(results) => (results, vector_weight),
        Err(error) if hybrid => {
            if vector_only {
                lexical = keyword_search().await?;
                crate::cloud::augment_keyword(
                    &state,
                    &request,
                    &mut lexical,
                    candidate_k,
                    &mut warnings,
                )
                .await;
            }
            warnings.push(format!("向量检索暂不可用，本次已使用全文检索：{error}"));
            (vec![], 0.0)
        }
        Err(error) => return Err(error),
    };
    let mut hits = match request.mode.as_str() {
        "keyword" => lexical,
        "vector" => vector,
        _ => fuse(lexical, vector, fusion_weight, config.rag.rrf_k),
    };
    hits.truncate(candidate_k);
    if request.rerank && !hits.is_empty() {
        let id = request
            .reranker_model_id
            .as_ref()
            .or(config.rag.reranker_model_id.as_ref());
        if let Some(model) = id.and_then(|id| {
            config
                .models
                .iter()
                .find(|model| &model.id == id && model.kind == "reranker")
        }) {
            let texts = hits
                .iter()
                .map(|hit| format!("{}\n{}", hit.title, hit.text))
                .collect::<Vec<_>>();
            match state.providers.rerank(model, &request.query, &texts).await {
                Ok(ranked) => {
                    let mut selected = Vec::with_capacity(ranked.len());
                    for (index, score) in ranked {
                        let mut hit = hits[index].clone();
                        hit.rerank_score = Some(score);
                        hit.score = score;
                        selected.push(hit);
                    }
                    selected.sort_by(|a, b| {
                        b.score
                            .total_cmp(&a.score)
                            .then_with(|| a.chunk_id.cmp(&b.chunk_id))
                    });
                    hits = selected;
                }
                Err(error) => warnings.push(format!("重排服务暂不可用，已保留检索排序：{error}")),
            }
        } else {
            warnings.push("尚未配置 Reranker，已保留检索排序".into());
        }
    }
    let mut counts = HashMap::new();
    let max_per_document = request.top_k.div_ceil(2).max(2);
    let mut distinct = Vec::new();
    let mut remaining = Vec::new();
    for hit in hits {
        let count = counts.entry(hit.document_id.clone()).or_insert(0);
        if *count < max_per_document {
            *count += 1;
            distinct.push(hit);
        } else {
            remaining.push(hit);
        }
    }
    if distinct.len() < request.top_k {
        distinct.extend(remaining);
    }
    distinct.truncate(request.top_k);
    Ok(SearchResponse {
        results: distinct,
        mode: request.mode,
        took_ms: started.elapsed().as_millis(),
        warnings,
    })
}

pub fn fuse(
    mut lexical: Vec<SearchHit>,
    mut vector: Vec<SearchHit>,
    vector_weight: f32,
    k: f32,
) -> Vec<SearchHit> {
    if vector_weight == 0.0 {
        vector.clear();
    } else if vector_weight == 1.0 {
        lexical.clear();
    }
    let mut by_id: HashMap<String, SearchHit> = HashMap::new();
    let lexical_weight = if vector.is_empty() {
        1.0
    } else {
        1.0 - vector_weight
    };
    let vector_weight = if lexical.is_empty() {
        1.0
    } else {
        vector_weight
    };
    for (rank, mut hit) in lexical.into_iter().enumerate() {
        hit.lexical_score = Some(hit.lexical_score.unwrap_or(hit.score));
        hit.score = lexical_weight / (k + rank as f32 + 1.0);
        by_id.insert(hit.chunk_id.clone(), hit);
    }
    for (rank, mut hit) in vector.into_iter().enumerate() {
        let vector_score = hit.vector_score.unwrap_or(hit.score);
        let score = vector_weight / (k + rank as f32 + 1.0);
        if let Some(existing) = by_id.get_mut(&hit.chunk_id) {
            existing.vector_score = Some(vector_score);
            existing.score += score;
        } else {
            hit.vector_score = Some(vector_score);
            hit.score = score;
            by_id.insert(hit.chunk_id.clone(), hit);
        }
    }
    let mut hits: Vec<_> = by_id.into_values().collect();
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.chunk_id.cmp(&b.chunk_id))
    });
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hit(id: &str, score: f32) -> SearchHit {
        SearchHit {
            chunk_id: id.into(),
            score,
            ..Default::default()
        }
    }
    #[tokio::test]
    async fn retrieval_uses_the_request_configuration_snapshot() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let state = AppState::open(directory.path(), None, vec![], vec![])?;
        let mut config = state.config.get();
        config.rag.vector_weight = 0.0;
        state.config.save(config)?;
        let snapshot = state.config.get();
        let mut changed = snapshot.clone();
        changed.rag.vector_weight = 1.0;
        state.config.save(changed)?;
        let request = SearchRequest {
            query: "document".into(),
            mode: "hybrid".into(),
            ..Default::default()
        };
        let captured = search_with_config(state.clone(), request.clone(), &snapshot).await?;
        assert!(captured.warnings.is_empty());
        let current = search(state, request).await?;
        assert_eq!(current.warnings.len(), 1);
        Ok(())
    }

    #[test]
    fn zero_weight_retrievers_do_not_contribute_candidates() {
        let lexical = vec![hit("lexical", 3.0)];
        let vector = vec![hit("vector", 0.9)];
        let keyword = fuse(lexical.clone(), vector.clone(), 0.0, 60.0);
        assert_eq!(keyword.len(), 1);
        assert_eq!(keyword[0].chunk_id, "lexical");
        let semantic = fuse(lexical.clone(), vector.clone(), 1.0, 60.0);
        assert_eq!(semantic.len(), 1);
        assert_eq!(semantic[0].chunk_id, "vector");
        assert!(fuse(vec![], vector, 0.0, 60.0).is_empty());
        assert!(fuse(lexical, vec![], 1.0, 60.0).is_empty());
    }

    #[test]
    fn reciprocal_rank_fusion_combines_overlap_without_comparing_score_scales() {
        let hits = fuse(
            vec![hit("one", 1000.0), hit("both", 100.0)],
            vec![hit("both", 0.9), hit("two", 0.8)],
            0.5,
            60.0,
        );
        assert_eq!(hits[0].chunk_id, "both");
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].lexical_score, Some(100.0));
        assert_eq!(hits[0].vector_score, Some(0.9));
    }
}
