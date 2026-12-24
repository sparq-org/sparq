// Key Vault access for the sparq-lws-core `azure-kv` blob key provider.
//
// Grants ONE user-assigned managed identity the two data-plane operations the
// provider calls, wrapKey and unwrapKey. The RBAC role also allows reading the
// key's metadata and public part.
//
// This template grants nothing to a human principal, but it does not remove a
// grant that already exists. Key Vault Administrator, Key Vault Crypto Officer and
// Key Vault Crypto User all include unwrapKey, and whoever can assign roles or
// edit access policies on the vault can grant it. Review those assignments.
//
// It targets Microsoft.KeyVault/vaults. Managed HSM has its own local role
// assignments; see README.md in this directory.
//
// Deploy beside an existing vault and identity:
//   az deployment group create -g <RG> -f crypt-key-vault-access.bicep \
//     -p vaultName=<VAULT> keyName=blob-kek \
//        workloadPrincipalId=<IDENTITY_PRINCIPAL_ID> rbacAuthorization=true

@description('Name of the existing Key Vault holding the key. Not a Managed HSM.')
param vaultName string

@description('Name of the existing key the server wraps data keys with.')
param keyName string

@description('Object (principal) id of the workload user-assigned managed identity.')
param workloadPrincipalId string

@description('Set true for an RBAC vault, false for a vault still using access policies.')
param rbacAuthorization bool = true

resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: vaultName
}

resource key 'Microsoft.KeyVault/vaults/keys@2023-07-01' existing = {
  parent: vault
  name: keyName
}

// Key Vault Crypto Service Encryption User: keys/read, keys/wrap/action and
// keys/unwrap/action only. Check with
//   az role definition list --name "Key Vault Crypto Service Encryption User"
// Scoped to the single key.
var wrapUnwrapRoleId = 'e147488a-f6f5-4113-8e2d-b22465e65bf6'

resource wrapUnwrap 'Microsoft.Authorization/roleAssignments@2022-04-01' = if (rbacAuthorization) {
  scope: key
  name: guid(key.id, workloadPrincipalId, wrapUnwrapRoleId)
  properties: {
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', wrapUnwrapRoleId)
    principalId: workloadPrincipalId
    principalType: 'ServicePrincipal'
  }
}

// Access-policy vaults cannot scope a permission to one key, so the policy below
// lists only wrapKey and unwrapKey. Prefer an RBAC vault, where the assignment
// above is scoped to the single key.
resource accessPolicy 'Microsoft.KeyVault/vaults/accessPolicies@2023-07-01' = if (!rbacAuthorization) {
  parent: vault
  name: 'add'
  properties: {
    accessPolicies: [
      {
        tenantId: vault.properties.tenantId
        objectId: workloadPrincipalId
        permissions: {
          keys: [
            'wrapKey'
            'unwrapKey'
          ]
        }
      }
    ]
  }
}

@description('The versionless key URL for SOLID_SERVER_CRYPT_AZURE_KEY_URL.')
output keyUrl string = '${vault.properties.vaultUri}keys/${keyName}'
