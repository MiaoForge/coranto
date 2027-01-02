import type {
  DiscoveredMailingListDto,
  DiscoveredMailingListsResponse,
  GithubAuthAccountDto,
  GithubAuthStatusResponse,
  GithubRepoSearchItemDto,
  GithubRepoSearchResponse,
  InspectLocalRepoResponse,
  LocalGitRemoteDto,
} from "../../generated";
import {
  asRecord,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";
import {
  decodeProtocolKind,
  decodeSubscriptionKind,
} from "./common";

function decodeGithubRepoSearchItem(
  value: unknown,
  label: string,
): GithubRepoSearchItemDto {
  const obj = asRecord(value, label);
  return {
    full_name: reqString(obj, "full_name", label),
    name: reqString(obj, "name", label),
    description: optString(obj, "description", label),
    url: reqString(obj, "url", label),
    stargazers_count: reqNumber(obj, "stargazers_count", label),
    is_private: reqBoolean(obj, "is_private", label),
  };
}

export function decodeGithubRepoSearchResponse(
  value: unknown,
): GithubRepoSearchResponse {
  const label = "GithubRepoSearchResponse";
  const obj = asRecord(value, label);
  return {
    query: reqString(obj, "query", label),
    items: reqArray(obj.items, `${label}.items`, decodeGithubRepoSearchItem),
  };
}

function decodeGithubAuthAccount(
  value: unknown,
  label: string,
): GithubAuthAccountDto {
  const obj = asRecord(value, label);
  return {
    host: reqString(obj, "host", label),
    username: reqString(obj, "username", label),
    active: reqBoolean(obj, "active", label),
    protocol: optString(obj, "protocol", label),
    scopes: reqArray(obj.scopes ?? [], `${label}.scopes`, (entry, l) => {
      if (typeof entry !== "string") {
        throw new Error(`${l}: expected string`);
      }
      return entry;
    }),
  };
}

export function decodeGithubAuthStatusResponse(
  value: unknown,
): GithubAuthStatusResponse {
  const label = "GithubAuthStatusResponse";
  const obj = asRecord(value, label);
  return {
    gh_available: reqBoolean(obj, "gh_available", label),
    accounts: reqArray(obj.accounts, `${label}.accounts`, decodeGithubAuthAccount),
    active_account: optString(obj, "active_account", label),
    error: optString(obj, "error", label),
  };
}

function decodeLocalGitRemote(
  value: unknown,
  label: string,
): LocalGitRemoteDto {
  const obj = asRecord(value, label);
  return {
    name: reqString(obj, "name", label),
    fetch_url: reqString(obj, "fetch_url", label),
    github_slug: optString(obj, "github_slug", label),
  };
}

function decodeDiscoveredMailingList(
  value: unknown,
  label: string,
): DiscoveredMailingListDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    name: reqString(obj, "name", label),
    list_address: reqString(obj, "list_address", label),
    description: reqString(obj, "description", label),
    kind: decodeSubscriptionKind(obj.kind, `${label}.kind`),
    query_expr: reqString(obj, "query_expr", label),
    source: reqString(obj, "source", label),
    subscribed: reqBoolean(obj, "subscribed", label),
    subscription_id: optString(obj, "subscription_id", label),
  };
}

export function decodeDiscoveredMailingListsResponse(
  value: unknown,
): DiscoveredMailingListsResponse {
  const label = "DiscoveredMailingListsResponse";
  const obj = asRecord(value, label);
  return {
    repo_id: optString(obj, "repo_id", label),
    slug: optString(obj, "slug", label),
    local_git_path: optString(obj, "local_git_path", label),
    items: reqArray(obj.items, `${label}.items`, decodeDiscoveredMailingList),
  };
}

export function decodeInspectLocalRepoResponse(
  value: unknown,
): InspectLocalRepoResponse {
  const label = "InspectLocalRepoResponse";
  const obj = asRecord(value, label);
  return {
    local_path: reqString(obj, "local_path", label),
    remotes: reqArray(obj.remotes, `${label}.remotes`, decodeLocalGitRemote),
    detected_slug: optString(obj, "detected_slug", label),
    upstream_slug: optString(obj, "upstream_slug", label),
    is_fork: reqBoolean(obj, "is_fork", label),
    suggested_display_name: optString(obj, "suggested_display_name", label),
    suggested_protocol: decodeProtocolKind(
      obj.suggested_protocol,
      `${label}.suggested_protocol`,
    ),
    gh_lookup_note: optString(obj, "gh_lookup_note", label),
    discovered_mailing_lists: reqArray(
      obj.discovered_mailing_lists,
      `${label}.discovered_mailing_lists`,
      decodeDiscoveredMailingList,
    ),
  };
}
