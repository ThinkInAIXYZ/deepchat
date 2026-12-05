import { ref, computed, watch, onMounted, onUnmounted, type Ref, type ComputedRef } from 'vue'

import type { SkillMetadata } from '@shared/types/skill'
import type { UnifiedSkillItem } from '@shared/types/skillManagement'

import { createSkillClient } from '@api/SkillClient'

import { useSkillsStore } from '@/stores/skillsStore'

export function useSkillsData(
  conversationId: Ref<string | null> | ComputedRef<string | null>,
  agentId: Ref<string | null> | ComputedRef<string | null>,
  workspacePath?: Ref<string | null> | ComputedRef<string | null>
) {
  const skillClient = createSkillClient()
  const skillsStore = useSkillsStore()
  let unsubscribeSkillSessionChanged: (() => void) | null = null
  let unsubscribeCatalogChanged: (() => void) | null = null
  let projectLoadSequence = 0
  const projectSkills = ref<UnifiedSkillItem[]>([])
  const projectLoading = ref(false)
  const normalizedWorkspacePath = computed(() => workspacePath?.value?.trim() || null)
  let activeSkillsLoadSequence = 0
  let activeSkillMutationSequence = 0

  const sessionActiveSkills = ref<string[]>([])
  const pendingSkills = ref<string[]>([])
  const sessionActiveSkillsLoading = ref(false)
  const sessionActiveSkillRemoving = ref<string | null>(null)
  const normalizedAgentId = computed(() => agentId.value?.trim() || null)

  const skills = computed<SkillMetadata[]>(() =>
    !normalizedAgentId.value
      ? []
      : normalizedWorkspacePath.value
        ? projectSkills.value
        : skillsStore.getSkillsForAgent(normalizedAgentId.value)
  )
  const loading = computed(() =>
    Boolean(
      normalizedAgentId.value &&
      (sessionActiveSkillsLoading.value ||
        projectLoading.value ||
        skillsStore.isSkillsLoading(normalizedAgentId.value))
    )
  )

  const composerActiveSkills = computed(() => pendingSkills.value)

  const composerActiveCount = computed(() => composerActiveSkills.value.length)

  const composerActiveSkillItems = computed(() => {
    const activeSet = new Set(composerActiveSkills.value)
    return skills.value.filter((skill) => activeSet.has(skill.name))
  })

  const availableSkills = computed(() => {
    const activeSet = new Set(composerActiveSkills.value)
    return skills.value.filter((skill) => !activeSet.has(skill.name))
  })

  const loadActiveSkills = async () => {
    const requestedConversationId = conversationId.value
    const sequence = ++activeSkillsLoadSequence
    if (!requestedConversationId || !normalizedAgentId.value) {
      sessionActiveSkills.value = []
      sessionActiveSkillsLoading.value = false
      return
    }

    sessionActiveSkillsLoading.value = true
    try {
      const loadedSkills = await skillClient.getActiveSkills(requestedConversationId)
      if (
        sequence === activeSkillsLoadSequence &&
        conversationId.value === requestedConversationId
      ) {
        sessionActiveSkills.value = loadedSkills
      }
    } catch (error) {
      console.error('[useSkillsData] Failed to load active skills:', error)
      if (
        sequence === activeSkillsLoadSequence &&
        conversationId.value === requestedConversationId
      ) {
        sessionActiveSkills.value = []
      }
    } finally {
      if (sequence === activeSkillsLoadSequence) {
        sessionActiveSkillsLoading.value = false
      }
    }
  }

  const toggleSkill = async (skillName: string) => {
    const isCurrentlyPending = pendingSkills.value.includes(skillName)
    pendingSkills.value = isCurrentlyPending
      ? pendingSkills.value.filter((s) => s !== skillName)
      : [...pendingSkills.value, skillName]
  }

  const activateSkill = async (skillName: string) => {
    if (!pendingSkills.value.includes(skillName)) {
      pendingSkills.value = [...pendingSkills.value, skillName]
    }
  }

  const deactivateSkill = async (skillName: string) => {
    pendingSkills.value = pendingSkills.value.filter((s) => s !== skillName)
  }

  const consumePendingSkills = () => {
    const pending = [...pendingSkills.value]
    pendingSkills.value = []
    return pending
  }

  const clearPendingSkills = () => {
    pendingSkills.value = []
  }

  const removeSessionActiveSkill = async (skillName: string) => {
    const requestedConversationId = conversationId.value
    if (
      !normalizedAgentId.value ||
      !requestedConversationId ||
      sessionActiveSkillsLoading.value ||
      sessionActiveSkillRemoving.value
    ) {
      return
    }

    if (!sessionActiveSkills.value.includes(skillName)) {
      return
    }

    const mutationSequence = ++activeSkillMutationSequence
    sessionActiveSkillRemoving.value = skillName
    try {
      const updatedSkills = await skillClient.removeActiveSkill(requestedConversationId, skillName)
      if (
        mutationSequence === activeSkillMutationSequence &&
        conversationId.value === requestedConversationId
      ) {
        sessionActiveSkills.value = updatedSkills
      }
    } catch (error) {
      if (
        mutationSequence === activeSkillMutationSequence &&
        conversationId.value === requestedConversationId
      ) {
        throw error
      }
    } finally {
      if (mutationSequence === activeSkillMutationSequence) {
        sessionActiveSkillRemoving.value = null
      }
    }
  }

  const handleSkillSessionChanged = (payload: {
    conversationId: string
    skills: string[]
    change: 'activated' | 'deactivated'
  }) => {
    if (
      normalizedAgentId.value &&
      payload.conversationId === conversationId.value &&
      Array.isArray(payload.skills)
    ) {
      if (sessionActiveSkillsLoading.value) {
        void loadActiveSkills()
        return
      }

      if (payload.change === 'activated') {
        const currentSet = new Set(sessionActiveSkills.value)
        payload.skills.forEach((skill: string) => currentSet.add(skill))
        sessionActiveSkills.value = Array.from(currentSet)
        return
      }

      const deactivatedSet = new Set(payload.skills)
      sessionActiveSkills.value = sessionActiveSkills.value.filter(
        (skill) => !deactivatedSet.has(skill)
      )
    }
  }

  const refreshProjectSkills = async () => {
    const sequence = ++projectLoadSequence
    const requestedWorkspace = normalizedWorkspacePath.value
    const requestedAgent = normalizedAgentId.value
    if (!requestedWorkspace || !requestedAgent) {
      projectSkills.value = []
      projectLoading.value = false
      return
    }
    projectLoading.value = true
    try {
      const catalog = await skillClient.getUnifiedSkillCatalog(requestedAgent, requestedWorkspace)
      if (sequence === projectLoadSequence) projectSkills.value = catalog
    } catch (error) {
      if (sequence === projectLoadSequence) projectSkills.value = []
      console.error('[useSkillsData] Failed to load project skills:', error)
    } finally {
      if (sequence === projectLoadSequence) projectLoading.value = false
    }
  }

  const handleWindowFocus = () => {
    if (!projectLoading.value) void refreshProjectSkills()
  }

  watch(
    [() => conversationId.value, normalizedAgentId, normalizedWorkspacePath],
    () => {
      activeSkillMutationSequence += 1
      sessionActiveSkills.value = []
      sessionActiveSkillRemoving.value = null
      void loadActiveSkills()
    },
    { immediate: true }
  )

  watch(
    [normalizedAgentId, normalizedWorkspacePath],
    ([nextAgentId, nextWorkspace], [previousAgentId, previousWorkspace]) => {
      projectSkills.value = []
      if (
        previousAgentId &&
        (previousAgentId !== nextAgentId || previousWorkspace !== nextWorkspace)
      ) {
        pendingSkills.value = []
      }
      if (nextAgentId && !nextWorkspace) void skillsStore.ensureSkillsLoaded(nextAgentId)
      void refreshProjectSkills()
    },
    { immediate: true }
  )

  onMounted(() => {
    unsubscribeSkillSessionChanged = skillClient.onSessionChanged(handleSkillSessionChanged)
    unsubscribeCatalogChanged = skillClient.onCatalogChanged(() => {
      if (normalizedWorkspacePath.value) void refreshProjectSkills()
    })
    window.addEventListener('focus', handleWindowFocus)
  })

  onUnmounted(() => {
    projectLoadSequence += 1
    unsubscribeCatalogChanged?.()
    window.removeEventListener('focus', handleWindowFocus)
    unsubscribeSkillSessionChanged?.()
    unsubscribeSkillSessionChanged = null
  })

  return {
    skills,
    composerActiveSkills,
    composerActiveCount,
    composerActiveSkillItems,
    availableSkills,
    loading,
    pendingSkills,
    sessionActiveSkills,
    sessionActiveSkillsLoading,
    sessionActiveSkillRemoving,

    loadActiveSkills,
    toggleSkill,
    activateSkill,
    deactivateSkill,
    consumePendingSkills,
    clearPendingSkills,
    removeSessionActiveSkill
  }
}
